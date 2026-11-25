#import <Cocoa/Cocoa.h>
#import <WebKit/WebKit.h>
#import <objc/runtime.h>

// AppKit's undo manager does not own Monaco's model edits. Keep the normal
// responder chain for native sheets and other inputs in the workbench.
@interface DSSQLHistoryMenu : NSObject <NSMenuItemValidation>
@property(nonatomic, weak) WKWebView *webView;
@end

@implementation DSSQLHistoryMenu
- (BOOL)webViewHasFocus {
    WKWebView *view = self.webView;
    NSWindow *window = view.window;
    NSResponder *first = window.firstResponder;
    return window && NSApp.keyWindow == window && !window.attachedSheet &&
        (first == view || ([first isKindOfClass:NSView.class] && [(NSView *)first isDescendantOf:view]));
}

- (SEL)originalAction:(NSMenuItem *)item {
    return item.action == @selector(editorUndo:) ? NSSelectorFromString(@"undo:") : NSSelectorFromString(@"redo:");
}

- (BOOL)validateMenuItem:(NSMenuItem *)item {
    if ([self webViewHasFocus]) return YES;
    SEL action = [self originalAction:item];
    id target = [NSApp targetForAction:action];
    if (!target) return NO;
    NSMenuItem *original = [item copy];
    original.target = nil;
    original.action = action;
    if ([target respondsToSelector:@selector(validateMenuItem:)])
        return [target validateMenuItem:original];
    if ([target respondsToSelector:@selector(validateUserInterfaceItem:)])
        return [target validateUserInterfaceItem:original];
    return YES;
}

- (void)forwardItem:(NSMenuItem *)item script:(NSString *)script {
    SEL action = [self originalAction:item];
    if (![self webViewHasFocus]) {
        [NSApp sendAction:action to:nil from:item];
        return;
    }
    NSWindow *window = self.webView.window;
    NSResponder *first = window.firstResponder;
    [self.webView evaluateJavaScript:script completionHandler:^(id result, NSError *error) {
        // A cancelled JS event consumed this one action. Fall back only on an
        // explicit unhandled reply while the same responder still has focus.
        if (!error && [result isEqual:@YES] && [self webViewHasFocus] && window.firstResponder == first)
            [NSApp sendAction:action to:nil from:item];
    }];
}

- (void)editorUndo:(NSMenuItem *)item {
    [self forwardItem:item script:@"document.dispatchEvent(new Event('datastratum:editor-undo',{cancelable:true}))"];
}
- (void)editorRedo:(NSMenuItem *)item {
    [self forwardItem:item script:@"document.dispatchEvent(new Event('datastratum:editor-redo',{cancelable:true}))"];
}
@end

void ds_install_editor_history(void *webView) {
    WKWebView *view = (__bridge WKWebView *)webView;
    DSSQLHistoryMenu *router = [DSSQLHistoryMenu new];
    router.webView = view;
    static char association;
    objc_setAssociatedObject(view, &association, router, OBJC_ASSOCIATION_RETAIN_NONATOMIC);
    for (NSMenuItem *top in NSApp.mainMenu.itemArray) {
        for (NSMenuItem *item in top.submenu.itemArray) {
            SEL action = item.action;
            if (item.target || (action != NSSelectorFromString(@"undo:") && action != NSSelectorFromString(@"redo:")))
                continue;
            item.target = router;
            item.action = action == NSSelectorFromString(@"undo:") ? @selector(editorUndo:) : @selector(editorRedo:);
        }
    }
}
