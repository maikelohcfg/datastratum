#import <AppKit/AppKit.h>

int datastratum_pairing(const char *code) {
    @autoreleasepool {
        [NSApplication sharedApplication];
        [NSApp setActivationPolicy:NSApplicationActivationPolicyAccessory];
        [NSApp finishLaunching];
        NSAlert *alert = [[NSAlert alloc] init];
        alert.messageText = @"DataStratum pairing";
        alert.informativeText = [NSString stringWithFormat:@"Enter this code in DataStratum\n\n%s\n\nExpires in 90 seconds.", code];
        [alert addButtonWithTitle:@"Close"];
        alert.window.title = @"DataStratum pairing";
        [NSApp activateIgnoringOtherApps:YES];
        [alert runModal];
        return 0;
    }
}
