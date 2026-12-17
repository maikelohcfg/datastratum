#import <AppKit/AppKit.h>

// A small floating panel that never activates this process. The operator keeps
// typing in DataStratum while reading the code. The parent bridge kills this
// helper as soon as the request is confirmed, rejected, expires or disconnects.
@interface DataStratumPairingCloser : NSObject
@end
@implementation DataStratumPairingCloser
- (void)close:(id)sender {
    [NSApp terminate:nil];
}
@end

static NSTextField *label(NSString *text, CGFloat size, NSFontWeight weight) {
    NSTextField *field = [NSTextField labelWithString:text];
    field.font = [NSFont systemFontOfSize:size weight:weight];
    field.alignment = NSTextAlignmentCenter;
    field.selectable = NO;
    return field;
}

int datastratum_pairing(const char *code) {
    @autoreleasepool {
        [NSApplication sharedApplication];
        [NSApp setActivationPolicy:NSApplicationActivationPolicyAccessory];
        [NSApp finishLaunching];
        NSPanel *panel = [[NSPanel alloc]
            initWithContentRect:NSMakeRect(0, 0, 320, 170)
                      styleMask:NSWindowStyleMaskTitled | NSWindowStyleMaskClosable |
                                NSWindowStyleMaskNonactivatingPanel | NSWindowStyleMaskUtilityWindow
                        backing:NSBackingStoreBuffered
                          defer:NO];
        panel.title = @"DataStratum pairing";
        panel.floatingPanel = YES;
        panel.level = NSFloatingWindowLevel;
        panel.becomesKeyOnlyIfNeeded = YES;
        panel.hidesOnDeactivate = NO;
        panel.releasedWhenClosed = NO;
        panel.collectionBehavior = NSWindowCollectionBehaviorCanJoinAllSpaces |
                                   NSWindowCollectionBehaviorFullScreenAuxiliary;
        DataStratumPairingCloser *closer = [DataStratumPairingCloser new];
        NSButton *close = [NSButton buttonWithTitle:@"Close" target:closer action:@selector(close:)];
        NSStackView *stack = [NSStackView stackViewWithViews:@[
            label(@"Enter this code in DataStratum", 13, NSFontWeightRegular),
            label([NSString stringWithUTF8String:code], 30, NSFontWeightSemibold),
            label(@"Expires in 90 seconds.", 11, NSFontWeightRegular),
            close,
        ]];
        stack.orientation = NSUserInterfaceLayoutOrientationVertical;
        stack.spacing = 8;
        stack.edgeInsets = NSEdgeInsetsMake(16, 16, 16, 16);
        panel.contentView = stack;
        [[NSNotificationCenter defaultCenter] addObserverForName:NSWindowWillCloseNotification
                                                          object:panel
                                                           queue:nil
                                                      usingBlock:^(__unused NSNotification *note) {
            [NSApp terminate:nil];
        }];
        [panel center];
        // Show above other windows without taking focus from the operator's app.
        [panel orderFrontRegardless];
        [NSApp run];
        (void)closer;
        return 0;
    }
}
