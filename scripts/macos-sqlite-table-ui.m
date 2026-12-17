// The packaged WebView opens the selected table through the ordinary native file picker.
#define SQLITE_FILE_UI_ENTRY sharedSqliteFileMain
#include "macos-sqlite-file-ui.m"

static void tableStep(NSArray *action, NSString *root) {
    NSString *op = action[0], *name = action.count > 1 ? action[1] : nil;
    if ([op isEqualToString:@"press"]) press(mongoControl(name));
    else if ([op isEqualToString:@"pick"]) {
        raiseWorkbench();
        chooseFixture(@"Choose file…",name,@"open",root);
    } else if ([op isEqualToString:@"file-details"]) {
        sqliteFileDetails();
        waitName(name,nil,NO);
    } else if ([op isEqualToString:@"receipt"]) {
        if (!lookup(@"Connection details",@"AXButton",NO)) {
            NSString *file = [name stringByAppendingString:@" Open"];
            press(await(file,^id {return lookup(file,@"AXButton",NO) ?: lookup(name,@"AXButton",NO);}));
        }
        press(mongoControl(@"Connection details"));
    } else if ([op isEqualToString:@"tab"]) {
        press(await(name,^id {return lookup(name,@"AXRadioButton",NO) ?: lookup(name,@"AXTabButton",NO);}));
    } else if ([op isEqualToString:@"cell"] || [op isEqualToString:@"edit"] || [op isEqualToString:@"inspect"]) {
        id cell = mysqlDataCell(name);
        if (![op isEqualToString:@"cell"]) {
            focus(cell);
            key([op isEqualToString:@"edit"] ? 120 : 36, 0);
        }
    } else if ([op isEqualToString:@"input"]) profileText(name,nil,action[2]);
    else if ([op isEqualToString:@"text"]) waitName(name,nil,NO);
    else if ([op isEqualToString:@"disabled"]) {
        await(name,^id {
            id control = lookup(name,@"AXButton",NO);
            return control && ![attribute((__bridge AXUIElementRef)control,kAXEnabledAttribute) boolValue] ? control : nil;
        });
    } else if ([op isEqualToString:@"conflict"]) {
        id choice = await(@"row conflict",^id {return lookup(@"Compare conflicting row",nil,NO) ?: lookup(@"Compare row",@"AXButton",NO);});
        if ([role((__bridge AXUIElementRef)choice) isEqualToString:@"AXButton"]) press(choice);
    } else if ([op isEqualToString:@"rolledback"]) waitName(@"The SQLite database is busy or locked. SQLite applied no changes.",nil,NO);
    else if ([op isEqualToString:@"observe"]) databaseCheckpoint(root,name);
    else if ([op isEqualToString:@"screenshot"]) screenshot([root stringByAppendingPathComponent:@"table.png"]);
    else require(NO,@"Unknown SQLite Table Data acceptance action.");
}

int main(int argc, const char *argv[]) {
    @autoreleasepool {
        if (argc != 3 || !AXIsProcessTrusted()) return 2;
        NSString *binary = @(argv[1]), *root = @(argv[2]);
        @try {
            require([root.lastPathComponent hasPrefix:@"ds-sqlite-table-"],@"Expected an isolated SQLite Table Data fixture.");
            sqliteLaunch(binary,root);
            for (NSArray *action in keyRecipe(root,@"steps.json")) {
                step([action componentsJoinedByString:@" "]);
                tableStep(action,root);
            }
        } @catch (NSException *error) {
            fprintf(stderr,"Table Data acceptance failed at %s: %s\n",stage.UTF8String,error.reason.UTF8String);
            if (!inSystemPicker) dumpWindow();
            closeProduct();
            return 1;
        }
        closeProduct();
        return 0;
    }
}
