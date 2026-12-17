// Drive the installed workbench's command palette, file chooser, copy and result controls.
#define SQLITE_FILE_UI_ENTRY sharedSqliteFileEntry
#include "macos-sqlite-file-ui.m"
#include "macos-workbench-option.h"

static void analyticsAction(NSArray *action, NSString *root, NSString *binary) {
    NSString *op = action[0], *name = action.count > 1 ? action[1] : nil;
    if ([op isEqualToString:@"press"]) {
        // WebKit exposes buttons with aria-pressed as checkboxes in the AX tree.
        if ([@[@"Chart", @"Chart data", @"Joined rows", @"SQL"] containsObject:name])
            press(waitName(name, @"AXCheckBox", NO));
        else if ([name isEqualToString:@"Find a command"]) press(waitName(name, nil, NO));
        else press(mongoControl(name));
    }
    else if ([op isEqualToString:@"expand"]) expandExplorerBranch(name);
    else if ([op isEqualToString:@"enabled"]) mongoControl(name);
    else if ([op isEqualToString:@"disabled"]) {
        if ([name isEqualToString:@"Run join"]) mongoControl(@"Choose Parquet file");
        id control = lookup(name, @"AXButton", NO);
        require(!control || ![attribute((__bridge AXUIElementRef)control,kAXEnabledAttribute) boolValue],
                @"An action was available before its required inputs were confirmed.");
    } else if ([op isEqualToString:@"dialog"]) {
        id dialog = waitName(name, @"AXGroup", NO);
        id button = await(action[2], ^id {
            return within(@[dialog], ^BOOL(AXUIElementRef e){
                return [role(e) isEqualToString:@"AXButton"] && named(e, action[2], NO)
                    && [attribute(e, kAXEnabledAttribute) boolValue];
            }, YES).firstObject;
        });
        press(button);
    } else if ([op isEqualToString:@"field"]) {
        id input = focus(waitName(name, @"AXTextField", NO));
        key(0, kCGEventFlagMaskCommand);
        insertLine(action[2]);
        await(action[2], ^id {return [string(attribute((__bridge AXUIElementRef)input,kAXValueAttribute)) isEqualToString:action[2]] ? @YES : nil;});
    } else if ([op isEqualToString:@"text"]) waitName(name, nil, NO);
    else if ([op isEqualToString:@"contains"]) mongoMessage(name.lowercaseString);
    else if ([op isEqualToString:@"pick"]) {raiseWorkbench(); chooseFixture(name, action[2], @"open", root);}
    else if ([op isEqualToString:@"option"]) chooseWorkbenchOption(name, action[2]);
    else if ([op isEqualToString:@"observe"]) databaseCheckpoint(root, name);
    else if ([op isEqualToString:@"screenshot"]) screenshot([root stringByAppendingPathComponent:@"analytics.png"]);
    else if ([op isEqualToString:@"restart"]) {closeProduct(); app = NULL; sqliteLaunch(binary, root);}
    else require(NO, @"Unknown analytics walkthrough action.");
}

int main(int argc, const char *argv[]) {
    @autoreleasepool {
        if (argc != 3 || !AXIsProcessTrusted()) return 2;
        NSString *binary = @(argv[1]), *root = @(argv[2]);
        @try {
            require([root.lastPathComponent hasPrefix:@"ds-duckdb-analytics-"], @"Expected a disposable analytics directory.");
            sqliteLaunch(binary, root);
            for (NSArray *action in keyRecipe(root, @"steps.json")) {
                step([action componentsJoinedByString:@" "]);
                analyticsAction(action, root, binary);
            }
        } @catch (NSException *error) {
            fprintf(stderr, "Analytics stopped at %s: %s\n", stage.UTF8String, error.reason.UTF8String);
            if (!inSystemPicker) dumpWindow();
            closeProduct();
            return 1;
        }
        closeProduct();
        return 0;
    }
}
