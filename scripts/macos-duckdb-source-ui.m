// Exercise the same Cocoa picker and WebKit workbench shipped to users.
#define SQLITE_FILE_UI_ENTRY sharedSqliteFileEntry
#include "macos-sqlite-file-ui.m"

static void duckStep(NSArray *action, NSString *root) {
    NSString *op = action[0], *name = action.count > 1 ? action[1] : nil;
    if ([op isEqualToString:@"press"]) press(mongoControl(name));
    else if ([op isEqualToString:@"text"]) waitName(name,nil,NO);
    else if ([op isEqualToString:@"pick"]) {
        raiseWorkbench();
        chooseFixture(name, action[2], [action[3] isEqualToString:@"cancel_database"] ? @"cancel" : @"open",root);
    } else if ([op isEqualToString:@"table"]) {
        id table = waitName(@"Table to preview", @"AXPopUpButton", NO);
        press(table);
        id option = waitName(name, @"AXMenuItem", NO);
        press(option);
        await(@"selected DuckDB table", ^id {
            id selected = lookup(@"Table to preview",@"AXPopUpButton",NO);
            if (!selected || lookup(name,@"AXMenuItem",NO)) return nil;
            return [string(attribute((__bridge AXUIElementRef)selected,kAXValueAttribute)) isEqualToString:name] ? @YES : nil;
        });
        // Let AppKit finish dismissing the native options popup before the next WebKit action.
        nap(.45);
    } else if ([op isEqualToString:@"cell"]) {
        await(name, ^id {
            id grid = lookup(@"Preview rows", @"AXTable", NO);
            if (!grid) return nil;
            return within(@[grid], ^BOOL(AXUIElementRef e) {
                return [role(e) isEqualToString:@"AXCell"] && named(e,name,NO);
            }, YES).firstObject;
        });
    } else if ([op isEqualToString:@"screenshot"]) screenshot([root stringByAppendingPathComponent:@"source.png"]);
    else if ([op isEqualToString:@"observe"]) databaseCheckpoint(root,name);
    else require(NO,@"Unknown DuckDB acceptance action.");
}

int main(int argc, const char *argv[]) {
    @autoreleasepool {
        if (argc != 3 || !AXIsProcessTrusted()) return 2;
        NSString *binary = @(argv[1]), *root = @(argv[2]);
        @try {
            require([root.lastPathComponent hasPrefix:@"ds-duckdb-source-"],@"Use a disposable DuckDB acceptance directory.");
            sqliteLaunch(binary,root);
            for (NSArray *action in keyRecipe(root,@"steps.json")) {
                step([action componentsJoinedByString:@" "]);
                duckStep(action,root);
            }
        } @catch (NSException *error) {
            fprintf(stderr,"DuckDB acceptance stopped at %s: %s\n",stage.UTF8String,error.reason.UTF8String);
            if (!inSystemPicker) dumpWindow();
            closeProduct();
            return 1;
        }
        closeProduct();
        return 0;
    }
}
