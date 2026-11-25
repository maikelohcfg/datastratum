// Compile this standalone Cocoa control test on macOS. It never opens a vault.
#import "../sheet.m"

static int destination;
static NSString * const sample = @"synthetic-🔐-fixture";
static bool receives;
static bool available(void) { return true; }
static void finished(void *unused, int choice, const uint8_t *bytes, size_t count) {
    NSCAssert([NSThread isMainThread], @"completion is on AppKit's main thread");
    if (choice) {
        NSData *expected = [sample dataUsingEncoding:NSUTF8StringEncoding];
        NSCAssert(count == expected.length && !memcmp(bytes, expected.bytes, count), @"lossless protected field");
    } else {
        NSCAssert(!count, @"cancellation must carry no credential");
    }
    receives = true; destination = choice;
}
static void tick(void) {
    NSDate *until = [NSDate dateWithTimeIntervalSinceNow:0.01];
    NSEvent *event = [NSApp nextEventMatchingMask:NSEventMaskAny untilDate:until
                                           inMode:NSDefaultRunLoopMode dequeue:YES];
    if (event) [NSApp sendEvent:event];
    [[NSRunLoop currentRunLoop] runUntilDate:until];
}
static void waitFinished(int choice) {
    NSDate *end = [NSDate dateWithTimeIntervalSinceNow:3];
    while (!receives && [end timeIntervalSinceNow] > 0) tick();
    NSCAssert(receives && destination == choice, @"unexpected completion");
    receives = false;
}
static DSCredentialSheet *openSheet(NSWindow *owner, bool saved, bool replacing, bool availableNow) {
    bool shown = ds_credential_sheet((__bridge void *)owner, "Synthetic staging\nDatabase role    ds_fixture\nHost and port    127.0.0.1:5432",
        saved, replacing, availableNow, false, NULL, finished, available);
    NSCAssert(shown && owner.attachedSheet, @"must be an owned sheet");
    NSPanel *panel = (NSPanel *)owner.attachedSheet;
    panel.alphaValue = 0;
    NSStackView *stack = (NSStackView *)panel.contentView.subviews.firstObject;
    NSSecureTextField *protected = nil;
    for (NSView *row in stack.subviews) {
        for (NSView *control in row.subviews) {
            if ([control isKindOfClass:NSSecureTextField.class]) protected = (NSSecureTextField *)control;
        }
    }
    NSCAssert(protected && protected.stringValue.length == 0, @"an empty NSSecureTextField must receive entry");
    // AppKit exposes the cell as the accessibility element of NSSecureTextField.
    NSCAssert([[(id)protected.cell accessibilitySubrole] isEqualToString:NSAccessibilitySecureTextFieldSubrole],
              @"assistive technologies must receive a secure text-field subrole");
    NSCAssert([[(id)protected.cell accessibilityLabel] length] && [[(id)protected.cell accessibilityHelp] containsString:@"fixture"],
              @"the exposed secure cell must announce its label and target context");
    DSCredentialSheet *sheet = (DSCredentialSheet *)protected.delegate;
    NSCAssert(sheet && !sheet.primary.enabled && protected.accessibilityLabel.length, @"empty action / named protected field");
    [panel makeFirstResponder:nil];
    protected.stringValue = sample;
    [sheet controlTextDidChange:[NSNotification notificationWithName:NSControlTextDidChangeNotification object:protected]];
    return sheet;
}

int main(void) {
    @autoreleasepool {
        [NSApplication sharedApplication];
        [NSApp setActivationPolicy:NSApplicationActivationPolicyAccessory];
        [NSApp finishLaunching];
        NSWindow *owner = [[NSWindow alloc] initWithContentRect:NSMakeRect(-5000, -5000, 680, 500)
            styleMask:NSWindowStyleMaskTitled backing:NSBackingStoreBuffered defer:NO];
        owner.releasedWhenClosed = NO;
        owner.alphaValue = 0;
        [owner orderFront:nil];
        DSCredentialSheet *sheet = openSheet(owner, true, true, true);
        NSCAssert([sheet.primary.title isEqual:@"Review replacement"], @"separate replacement review");
        [sheet.primary performClick:nil];
        NSCAssert(sheet.confirming && sheet.entry.hidden && sheet.panel.firstResponder == sheet.cancel, @"confirmation initially focuses Cancel");
        [sheet.back performClick:nil];
        NSCAssert(!sheet.confirming && [sheet length] > 0, @"Back retains protected entry");
        [sheet.primary performClick:nil]; [sheet.primary performClick:nil]; waitFinished(1);
        NSCAssert(!sheet.field.stringValue.length, @"native field cleared");
        sheet = openSheet(owner, false, false, false);
        NSCAssert(!sheet.device.enabled && !sheet.primary.enabled && !sheet.sessionChoice, @"fallback must be explicit");
        [sheet.session performClick:nil];
        NSCAssert(sheet.primary.enabled && [sheet.primary.title isEqual:@"Use for this session"], @"temporary storage explicitly selected");
        [sheet.primary performClick:nil]; waitFinished(2);
        sheet = openSheet(owner, true, true, true);
        [sheet.cancel performClick:nil]; waitFinished(0);
        [owner close];
        puts("AppKit native credential controls passed: owned sheet, secure Unicode entry, explicit fallback, replacement/back, initial Cancel focus, cancellation and clearing.");
    }
}
