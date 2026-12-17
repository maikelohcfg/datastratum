// Use the existing desktop accessibility harness and its application-owned NSOpenPanel.
#define SQLITE_FILE_UI_ENTRY sharedSQLitePickerMain
#include "macos-sqlite-file-ui.m"

static void openFolder(NSString *path) {
    press(waitName(@"Find a command", nil, NO));
    inSystemPicker = YES;
    BOOL (^panel)(void) = ^BOOL { return lookup(@"Open", @"AXButton", NO) != nil; };
    pressPickerButton(@"Open workspace…", panel);
    waitName(@"Open", @"AXButton", NO);
    goToFixture(path);
    await(@"the selected example folder", ^id {
        return !panel() || lookup(path.lastPathComponent, nil, NO) ? @YES : nil;
    });
    if (panel()) pressPickerButton(@"Open", ^BOOL { return !panel(); });
    inSystemPicker = NO;
    waitName(@"Ecommerce", nil, NO);
}

int main(int argc, const char *argv[]) {
    @autoreleasepool {
        if (argc != 4 || !AXIsProcessTrusted()) return 2;
        NSString *path = @(argv[2]);
        @try {
            launch(@(argv[1]), YES, NO, NO, NO, nil);
            waitName(@"Disconnected", nil, NO);
            openFolder(path);
            waitName(@"Inspection only", nil, NO);
            press(waitName(@"Review workspace trust…", @"AXButton", NO));
            waitName(@"Trust reviewed contents", nil, NO);
            press(waitName(@"Trust these reviewed workspace files on this device.", @"AXCheckBox", NO));
            screenshot(@(argv[3]));
            press(waitName(@"Trust reviewed files", @"AXButton", NO));
            waitName(@"Trusted on this device", nil, NO);
            closeProduct();
            app = NULL;
            launch(@(argv[1]), YES, NO, NO, NO, nil);
            openFolder(path);
            waitName(@"Trusted on this device", nil, NO);
            press(waitName(@"Forget workspace trust", @"AXButton", NO));
            waitName(@"Inspection only", nil, NO);
            closeProduct();
        } @catch(NSException *e) {
            fprintf(stderr, "Workspace acceptance failed: %s\n",e.reason.UTF8String);
            if (!inSystemPicker) dumpWindow();
            closeProduct();
            return 1;
        }
        return 0;
    }
}
