#import <AppKit/AppKit.h>

static NSTextField *label(NSString *text, CGFloat size, NSFontWeight weight) {
    NSTextField *field = [NSTextField labelWithString:text];
    field.font = [NSFont systemFontOfSize:size weight:weight];
    field.alignment = NSTextAlignmentCenter;
    field.selectable = NO;
    return field;
}

// The parent stops this helper on confirmation, rejection, expiry or disconnect.
@interface DataStratumPairing : NSObject <NSApplicationDelegate, NSWindowDelegate>
@property(nonatomic, copy) NSString *code;
@property(nonatomic, strong) NSPanel *panel;
@end

@implementation DataStratumPairing
- (void)applicationWillFinishLaunching:(NSNotification *)notification {
    // A foreground MCP client can lose keyboard focus during AppKit launch,
    // even with a nonactivating panel. Keep activation disabled through launch.
    if (NSApp.activationPolicy != NSApplicationActivationPolicyProhibited &&
        ![NSApp setActivationPolicy:NSApplicationActivationPolicyProhibited]) {
        [NSApp terminate:nil];
    }
}

- (void)applicationDidFinishLaunching:(NSNotification *)notification {
    if (![NSApp setActivationPolicy:NSApplicationActivationPolicyAccessory]) {
        [NSApp terminate:nil];
        return;
    }
    NSPanel *panel = [[NSPanel alloc]
        initWithContentRect:NSMakeRect(0, 0, 320, 170)
                  styleMask:NSWindowStyleMaskTitled | NSWindowStyleMaskClosable |
                            NSWindowStyleMaskNonactivatingPanel | NSWindowStyleMaskUtilityWindow
                    backing:NSBackingStoreBuffered
                      defer:NO];
    self.panel = panel;
    panel.delegate = self;
    panel.title = @"DataStratum pairing";
    panel.floatingPanel = YES;
    panel.level = NSFloatingWindowLevel;
    panel.becomesKeyOnlyIfNeeded = YES;
    panel.hidesOnDeactivate = NO;
    panel.releasedWhenClosed = NO;
    panel.collectionBehavior = NSWindowCollectionBehaviorCanJoinAllSpaces |
                               NSWindowCollectionBehaviorFullScreenAuxiliary;
    NSButton *close = [NSButton buttonWithTitle:@"Close" target:panel action:@selector(performClose:)];
    NSStackView *stack = [NSStackView stackViewWithViews:@[
        label(@"Enter this code in DataStratum", 13, NSFontWeightRegular),
        label(self.code, 30, NSFontWeightSemibold),
        label(@"Expires in 90 seconds.", 11, NSFontWeightRegular),
        close,
    ]];
    stack.orientation = NSUserInterfaceLayoutOrientationVertical;
    stack.spacing = 8;
    stack.edgeInsets = NSEdgeInsetsMake(16, 16, 16, 16);
    panel.contentView = stack;
    [panel center];
    [panel orderFrontRegardless];
}

- (void)windowWillClose:(NSNotification *)notification {
    [NSApp terminate:nil];
}
@end

int datastratum_pairing(const char *code) {
    @autoreleasepool {
        [NSApplication sharedApplication];
        // NSApplication does not retain its delegate.
        __attribute__((objc_precise_lifetime)) DataStratumPairing *pairing = [DataStratumPairing new];
        pairing.code = [NSString stringWithUTF8String:code];
        NSApp.delegate = pairing;
        [NSApp run];
        return 0;
    }
}
