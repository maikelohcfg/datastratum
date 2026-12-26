// Opt-in macOS test client. A terminal launched from a background app can
// mask an activation bug. Launch this client in front and spawn the actual helper.
#import <AppKit/AppKit.h>

static void pump(void) {
    // Processing AppKit events matters. The first responder alone can stay set
    // even after the client is no longer active and its window is no longer key.
    NSEvent *event = [NSApp nextEventMatchingMask:NSEventMaskAny
                                       untilDate:[NSDate dateWithTimeIntervalSinceNow:0.025]
                                          inMode:NSDefaultRunLoopMode
                                         dequeue:YES];
    if (event) [NSApp sendEvent:event];
    [NSApp updateWindows];
}

static BOOL visible(pid_t pid) {
    NSArray *windows = CFBridgingRelease(CGWindowListCopyWindowInfo(
        kCGWindowListOptionOnScreenOnly | kCGWindowListExcludeDesktopElements, kCGNullWindowID));
    for (NSDictionary *info in windows) {
        if ([info[(__bridge NSString *)kCGWindowOwnerPID] intValue] != pid) continue;
        NSDictionary *rect = info[(__bridge NSString *)kCGWindowBounds];
        CGRect bounds;
        if (rect && CGRectMakeWithDictionaryRepresentation((__bridge CFDictionaryRef)rect, &bounds)
            && bounds.size.width >= 300 && bounds.size.height >= 150) return YES;
    }
    return NO;
}

static BOOL focused(NSWindow *window, NSView *control) {
    return NSApp.isActive && window.isKeyWindow && window.firstResponder == control &&
           NSWorkspace.sharedWorkspace.frontmostApplication.processIdentifier == getpid();
}

static const char *check(NSURL *binary, NSWindow *window, NSView *control) {
    NSPipe *input = [NSPipe pipe];
    NSTask *helper = [NSTask new];
    helper.executableURL = binary;
    helper.arguments = @[@"--pairing-window"];
    helper.standardInput = input;
    helper.standardOutput = [NSFileHandle fileHandleWithNullDevice];
    helper.standardError = [NSFileHandle fileHandleWithNullDevice];
    helper.environment = @{};
    if (![helper launchAndReturnError:NULL]) return "Unable to launch the companion.";
    [input.fileHandleForWriting writeData:[@"000000" dataUsingEncoding:NSASCIIStringEncoding]];

    NSDate *deadline = [NSDate dateWithTimeIntervalSinceNow:8];
    NSDate *shown = nil;
    const char *failure = "No full-size pairing panel appeared.";
    while (helper.running && deadline.timeIntervalSinceNow > 0) {
        @autoreleasepool {
            pump();
            if (!focused(window, control)) {
                failure = "The foreground client lost keyboard focus.";
                break;
            }
            if (visible(helper.processIdentifier)) {
                if (!shown) {
                    shown = [NSDate date];
                    failure = "The panel disappeared before the pipe closed.";
                }
                if (-shown.timeIntervalSinceNow >= 0.75) {
                    failure = NULL;
                    break;
                }
            } else if (shown) break;
        }
    }
    // Closing the bridge end of the pipe must retire the helper.
    [input.fileHandleForWriting closeFile];
    deadline = [NSDate dateWithTimeIntervalSinceNow:3];
    while (helper.running && deadline.timeIntervalSinceNow > 0) pump();
    if (helper.running) {
        [helper terminate];
        return "The helper stayed open after disconnect.";
    }
    if (failure) return failure;
    if (helper.terminationStatus) return "The helper did not exit cleanly.";
    return focused(window, control) ? NULL : "Closing the helper changed keyboard focus.";
}

int main(int argc, const char **argv) {
    @autoreleasepool {
        if (argc != 2) return 1;
        NSURL *binary = [NSURL fileURLWithPath:[NSString stringWithUTF8String:argv[1]]];
        [NSApplication sharedApplication];
        [NSApp finishLaunching];
        NSWindow *window = [[NSWindow alloc] initWithContentRect:NSMakeRect(0, 0, 380, 64)
            styleMask:NSWindowStyleMaskTitled backing:NSBackingStoreBuffered defer:NO];
        window.title = @"DataStratum pairing test";
        NSButton *control = [NSButton buttonWithTitle:@"Checking keyboard focus…" target:nil action:NULL];
        control.frame = NSMakeRect(52, 16, 276, 32);
        [window.contentView addSubview:control];
        [window center];
        [window setFrameOrigin:NSMakePoint(window.frame.origin.x, window.frame.origin.y - 168)];
        [window makeKeyAndOrderFront:nil];
        [window makeFirstResponder:control];
        NSDate *deadline = [NSDate dateWithTimeIntervalSinceNow:5];
        while (!focused(window, control) && deadline.timeIntervalSinceNow > 0) pump();
        if (!focused(window, control)) {
            puts("Test client did not become the foreground app.");
            return 1;
        }
        for (int i = 0; i < 3; i++) {
            const char *failure = check(binary, window, control);
            if (failure) {
                printf("Trial %d failed. %s\n", i + 1, failure);
                return 1;
            }
        }
        puts("PASS");
        return 0;
    }
}
