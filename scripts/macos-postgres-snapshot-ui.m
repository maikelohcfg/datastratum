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

static void chooseReceipt(NSString *label, NSArray<NSString *> *fields) {
    // WebKit exposes the native selection menu only for the active app.
    raiseWorkbench();
    press(waitName(label, @"AXPopUpButton", NO));
    id item = await(@"unique saved capture option", ^id {
        NSArray *choices = matches(^BOOL(AXUIElementRef e) {
            if (![role(e) isEqualToString:@"AXMenuItem"]) return NO;
            for (NSString *text in names(e)) {
                BOOL match = YES;
                for (NSString *field in fields) if (![text containsString:field]) match = NO;
                if (match) return YES;
            }
            return NO;
        }, NO);
        return choices.count == 1 ? choices.firstObject : nil;
    });
    press(item);
    await(@"selected saved capture", ^id {
        id control = lookup(label, @"AXPopUpButton", NO);
        if (!control || lookup(@"", @"AXMenuItem", YES)) return nil;
        NSString *selected = string(attribute((__bridge AXUIElementRef)control, kAXValueAttribute));
        for (NSString *field in fields) if (![selected containsString:field]) return nil;
        return @YES;
    });
    nap(.45);
}

int main(int argc, const char *argv[]) {
    @autoreleasepool {
        if (argc != 3 || !AXIsProcessTrusted()) return 2;
        NSString *binary = @(argv[1]), *root = @(argv[2]);
        @try {
            require([root.lastPathComponent hasPrefix:@"ds-pg-snapshot-"], @"Use the disposable snapshot fixture.");
            NSArray *actions = keyRecipe(root, @"steps.json");
            NSString *first = [actions.firstObject firstObject];
            if (![@[@"connect", @"offline"] containsObject:first]) launch(binary, NO, NO, NO, NO, nil);
            for (NSArray<NSString *> *action in actions) {
                NSString *op = action.firstObject, *name = action.count > 1 ? action[1] : nil;
                step([action componentsJoinedByString:@" "]);
                if ([op isEqualToString:@"press"] && [name isEqualToString:@"Find a command"]) press(waitName(name, nil, NO));
                else if ([op isEqualToString:@"press"]) press(snapshotControl(name));
                else if ([op isEqualToString:@"field"]) mongoReplaceText(name, @"AXTextField", action[2]);
                else if ([op isEqualToString:@"contains"]) mongoMessage(name.lowercaseString);
                else if ([op isEqualToString:@"select"]) chooseWorkbenchOption(name, action[2]);
                else if ([op isEqualToString:@"receipt"]) chooseReceipt(name, [action subarrayWithRange:NSMakeRange(2, action.count - 2)]);
                else if ([op isEqualToString:@"evidence"]) {
                    await(@"value in selected comparison side", ^id {
                        id scope = lookup(name, nil, NO);
                        if (!scope) return nil;
                        return within(@[scope], ^BOOL(AXUIElementRef e) { return named(e, action[2], NO); }, YES).firstObject;
                    });
                }
                else if ([op isEqualToString:@"read-script"]) {
                    NSString *sql = await(@"complete migration SQL", ^id {
                        id scope = lookup(name ?: @"Complete SQL script", nil, NO);
                        if (!scope) return nil;
                        for (id item in within(@[scope], ^BOOL(AXUIElementRef e) {
                            return [string(attribute(e, kAXValueAttribute)) hasPrefix:@"BEGIN;"];
                        }, NO)) {
                            NSString *value = string(attribute((__bridge AXUIElementRef)item, kAXValueAttribute));
                            if ([value hasSuffix:@"COMMIT;"]) return value;
                        }
                        return nil;
                    });
                    require([sql writeToFile:[root stringByAppendingPathComponent:@"reviewed.sql"]
                                  atomically:YES encoding:NSUTF8StringEncoding error:nil], @"Could not save displayed SQL.");
                }
                else if ([op isEqualToString:@"connect"]) {
                    if (product) { closeProduct(); app = NULL; }
                    NSMutableDictionary *env = [NSProcessInfo.processInfo.environment mutableCopy];
                    env[@"PGDATABASE"] = name;
                    env[@"PGUSER"] = action[2];
                    launchWithEnvironment(binary, NO, NO, NO, NO, nil, env);
                }
                else if ([op isEqualToString:@"checkpoint"]) databaseCheckpoint(root, name);
                else if ([op isEqualToString:@"screenshot"]) screenshot([root stringByAppendingPathComponent:@"snapshot.png"]);
                else if ([op isEqualToString:@"offline"]) {
                    if (product) closeProduct();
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
