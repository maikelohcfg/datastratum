#import <AppKit/AppKit.h>

// Ask from the native side when the window's page did not answer the close
// review. Keep editing is the first, default button. Discarding needs a
// deliberate choice of the second button.
void ds_close_alert(void *owner, const char *title, const char *body, const char *discard, const char *keep,
                    void *ctx, void (*finish)(void *, bool)) {
    NSWindow *parent = (__bridge NSWindow *)owner;
    NSAlert *alert = [[NSAlert alloc] init];
    alert.alertStyle = NSAlertStyleWarning;
    alert.messageText = [NSString stringWithUTF8String:title] ?: @"";
    alert.informativeText = [NSString stringWithUTF8String:body] ?: @"";
    [alert addButtonWithTitle:[NSString stringWithUTF8String:keep] ?: @"Keep editing"];
    NSButton *destructive = [alert addButtonWithTitle:[NSString stringWithUTF8String:discard] ?: @"Discard"];
    if (@available(macOS 11.0, *)) destructive.hasDestructiveAction = YES;
    if (parent && !parent.attachedSheet) {
        [alert beginSheetModalForWindow:parent completionHandler:^(NSModalResponse response) {
            finish(ctx, response == NSAlertSecondButtonReturn);
        }];
    } else {
        // With no window (the exit's own question), bring DataStratum to the front first.
        if (!parent) {
            if (@available(macOS 14.0, *)) [NSApp activate];
            else [NSApp activateIgnoringOtherApps:YES];
        }
        finish(ctx, [alert runModal] == NSAlertSecondButtonReturn);
    }
}
