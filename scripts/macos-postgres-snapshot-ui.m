// Exercise the installed snapshot inspector using macOS Accessibility.
#define SQLITE_FILE_UI_ENTRY sharedSqliteFileEntry
#include "macos-sqlite-file-ui.m"
#include "macos-workbench-option.h"

static id snapshotControl(NSString *name) {
    return await(name, ^id {
        return matches(^BOOL(AXUIElementRef element) {
            return [@[@"AXButton", @"AXCheckBox", @"AXRadioButton", @"AXTabButton"] containsObject:role(element)]
                && named(element, name, NO) && [attribute(element, kAXEnabledAttribute) boolValue];
        }, YES).firstObject;
    });
}

int main(int argc, const char *argv[]) {
    @autoreleasepool {
        if (argc != 3 || !AXIsProcessTrusted()) return 2;
        NSString *binary = @(argv[1]), *root = @(argv[2]);
        @try {
            require([root.lastPathComponent hasPrefix:@"ds-pg-snapshot-"], @"Use the disposable snapshot fixture.");
            launch(binary, NO, NO, NO, NO, nil);
            for (NSArray<NSString *> *action in keyRecipe(root, @"steps.json")) {
                NSString *op = action.firstObject, *name = action.count > 1 ? action[1] : nil;
                step([action componentsJoinedByString:@" "]);
                if ([op isEqualToString:@"press"]) press(snapshotControl(name));
                else if ([op isEqualToString:@"contains"]) mongoMessage(name.lowercaseString);
                else if ([op isEqualToString:@"select"]) chooseWorkbenchOption(name, action[2]);
                else if ([op isEqualToString:@"checkpoint"]) databaseCheckpoint(root, name);
                else if ([op isEqualToString:@"screenshot"]) screenshot([root stringByAppendingPathComponent:@"snapshot.png"]);
                else if ([op isEqualToString:@"offline"]) {
                    closeProduct();
                    app = NULL;
                    launch(binary, YES, NO, NO, NO, nil);
                } else require(NO, @"Unknown schema snapshot walkthrough action.");
            }
        } @catch (NSException *error) {
            fprintf(stderr, "Snapshot stopped at %s: %s\n", stage.UTF8String, error.reason.UTF8String);
            dumpWindow();
            closeProduct();
            return 1;
        }
        closeProduct();
        return 0;
    }
}
