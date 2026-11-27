// Drive the mounted desktop and its attached AppKit picker using the fixture writer.
#define SQLITE_FILE_UI_ENTRY sharedSqliteFileEntry
#include "macos-sqlite-file-ui.m"
#include "macos-workbench-option.h"

int main(int argc, const char *argv[]) {
    @autoreleasepool {
        if (argc != 3 || !AXIsProcessTrusted()) return 2;
        NSString *binary = @(argv[1]), *root = @(argv[2]);
        @try {
            require([root.lastPathComponent hasPrefix:@"ds-pg-import-"], @"Expected the disposable import directory.");
            launch(binary, NO, YES, NO, NO, nil);
            for (NSArray<NSString *> *action in keyRecipe(root, @"steps.json")) {
                NSString *op = action.firstObject, *value = action.count > 1 ? action[1] : nil;
                step([action componentsJoinedByString:@" "]);
                if ([op isEqualToString:@"press"]) press(enabledButton(value));
                else if ([op isEqualToString:@"format"]) press(waitName(value, @"AXCheckBox", NO));
                else if ([op isEqualToString:@"map"]) chooseWorkbenchOption(value, action[2]);
                else if ([op isEqualToString:@"pick"]) {
                    require([value isEqualToString:value.lastPathComponent], @"Choose a fixture basename.");
                    raiseWorkbench();
                    chooseFixture(@"Choose file…", [[root stringByAppendingPathComponent:@"inputs"] stringByAppendingPathComponent:value], @"import", root);
                } else if ([op isEqualToString:@"contains"]) mongoMessage(value.lowercaseString);
                else if ([op isEqualToString:@"text"]) waitName(value, nil, NO);
                else if ([op isEqualToString:@"checkpoint"]) databaseCheckpoint(root, value);
                else if ([op isEqualToString:@"screenshot"]) screenshot([root stringByAppendingPathComponent:@"import.png"]);
                else require(NO, @"Unknown PostgreSQL import walkthrough action.");
            }
        } @catch (NSException *error) {
            fprintf(stderr,"Import stopped at %s: %s\n", stage.UTF8String,error.reason.UTF8String);
            if (!inSystemPicker) dumpWindow();
            closeProduct();
            return 1;
        }
        closeProduct();
        return 0;
    }
}
