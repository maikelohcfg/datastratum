// The shared harness owns the Launch Services instance, its AX tree and the attached native panels.
#define main sharedWorkbenchMain
#include "macos-sql-ui.m"
#undef main

static void goToFixture(NSString *location) {
    __block NSTimeInterval nextAttempt = 0;
    id sheet = await(@"AppKit Go to Folder", ^id {
        id locator = matches(^BOOL(AXUIElementRef e) {
            return [string(attribute(e, kAXIdentifierAttribute)) isEqualToString:@"GoToWindow"];
        }, YES).firstObject;
        if (locator) return locator;
        NSTimeInterval now = NSProcessInfo.processInfo.systemUptime;
        if (now >= nextAttempt && (lookup(@"Open", @"AXButton", NO) || lookup(@"Choose location", @"AXButton", NO))) {
            nativePanelNavigation(5, kCGEventFlagMaskCommand | kCGEventFlagMaskShift);
            nextAttempt = now + 2;
        }
        return nil;
    });
    id input = await(@"native path field", ^id {
        return within(@[sheet], ^BOOL(AXUIElementRef e) {
            return [@[@"AXTextField", @"AXComboBox"] containsObject:role(e)];
        }, YES).firstObject;
    });
    AXUIElementRef field = (__bridge AXUIElementRef)input;
    require(AXUIElementSetAttributeValue(field, kAXValueAttribute, (__bridge CFStringRef)location) == kAXErrorSuccess,
            @"Could not enter the disposable fixture path in AppKit.");
    await(@"exact native path", ^id {
        return [string(attribute(field, kAXValueAttribute)).stringByStandardizingPath
            isEqualToString:location.stringByStandardizingPath] ? @YES : nil;
    });
    nap(.85);
    nativePanelNavigation(36, 0);
}

static void chooseFixture(NSString *trigger, NSString *path, NSString *kind, NSString *root) {
    require([path hasPrefix:[root stringByAppendingString:@"/"]], @"Only fixture-owned destinations may be selected.");
    BOOL create = [kind isEqualToString:@"create"];
    NSString *accept = create ? @"Choose location" : @"Open";
    BOOL (^panelShown)(void) = ^BOOL{ return lookup(accept, @"AXButton", NO) != nil; };
    inSystemPicker = YES;
    pressPickerButton(trigger, panelShown);
    waitName(accept, @"AXButton", NO);
    if ([kind isEqualToString:@"cancel"]) {
        pressPickerButton(@"Cancel", ^BOOL{ return !panelShown(); });
        waitName(@"File selection cancelled.", nil, NO);
    } else {
        if (create) {
            id expand = matches(^BOOL(AXUIElementRef e) {
                return [role(e) isEqualToString:@"AXDisclosureTriangle"] &&
                    [string(attribute(e, kAXIdentifierAttribute)) isEqualToString:@"NS_OPEN_SAVE_DISCLOSURE_TRIANGLE"];
            }, YES).firstObject;
            if (expand && ![attribute((__bridge AXUIElementRef)expand, kAXValueAttribute) boolValue]) press(expand);
            id filename = waitName(@"database.sqlite3", @"AXTextField", NO);
            focus(filename);
            NSString *directory = path.stringByDeletingLastPathComponent;
            goToFixture(directory);
            waitName(directory.lastPathComponent, @"AXPopUpButton", NO);
            AXUIElementRef field = (__bridge AXUIElementRef)waitName(@"database.sqlite3", @"AXTextField", NO);
            require(AXUIElementSetAttributeValue(field, kAXValueAttribute, (__bridge CFStringRef)path.lastPathComponent) == kAXErrorSuccess,
                    @"Could not set the proposed filename in AppKit.");
            waitName(path.lastPathComponent, @"AXTextField", NO);
        } else {
            goToFixture(path);
            await(@"selection in the native file browser", ^id {
                return !panelShown() || lookup(path.lastPathComponent, nil, NO) ? @YES : nil;
            });
        }
        if (panelShown()) pressPickerButton(accept, ^BOOL { return !panelShown(); });
        waitName([kind isEqualToString:@"protected"] ? @"Private DataStratum file" :
                 [kind isEqualToString:@"import"] ? path.lastPathComponent : path, nil, NO);
    }
    inSystemPicker = NO;
}

static void sqliteLaunch(NSString *binary, NSString *root) {
    launch(binary, YES, NO, NO, NO, nil);
    waitName(@"Disconnected", nil, NO);
    require([[@(product.processIdentifier) stringValue] writeToFile:[root stringByAppendingPathComponent:@"product.pid"]
        atomically:YES encoding:NSUTF8StringEncoding error:nil], @"Cannot identify the owned application.");
}

static id sqliteFileDetails(void) {
    id scope = waitName(@"SQLite connection receipt", nil, NO);
    id details = await(@"File connection details", ^id {
        return within(@[scope], ^BOOL(AXUIElementRef e) {
            return named(e, @"Connection details", NO) && ([role(e) isEqualToString:@"AXDisclosureTriangle"]
                || [role(e) isEqualToString:@"AXButton"]);
        }, YES).firstObject;
    });
    if (![attribute((__bridge AXUIElementRef)details, kAXExpandedAttribute) boolValue]) press(details);
    waitName(@"SQLite runtime", nil, NO);
    return scope;
}

static void captureReceipt(NSArray *action, NSString *root) {
    id scope = sqliteFileDetails();
    for (NSString *value in [action subarrayWithRange:NSMakeRange(1, 3)]) {
        await(value, ^id {
            return within(@[scope], ^BOOL(AXUIElementRef e) { return named(e, value, NO); }, YES).firstObject;
        });
    }
    NSMutableSet *values = [NSMutableSet set];
    within(@[scope], ^BOOL(AXUIElementRef e) { [values addObjectsFromArray:names(e)]; return NO; }, NO);
    NSData *data = [NSJSONSerialization dataWithJSONObject:values.allObjects options:0 error:nil];
    require([data writeToFile:[[root stringByAppendingPathComponent:action.lastObject] stringByAppendingPathExtension:@"json"]
        atomically:YES], @"Could not record the packaged receipt values.");
}

#ifndef SQLITE_FILE_UI_ENTRY
#define SQLITE_FILE_UI_ENTRY main
#endif
int SQLITE_FILE_UI_ENTRY(int argc, const char *argv[]) {
    @autoreleasepool {
        if (argc != 3 || !AXIsProcessTrusted()) return 2;
        NSString *binary = @(argv[1]), *root = @(argv[2]);
        @try {
            require([root.lastPathComponent hasPrefix:@"ds-sqlite-"], @"Expected an isolated fixture directory.");
            sqliteLaunch(binary, root);
            for (NSArray *action in keyRecipe(root, @"steps.json")) {
                NSString *op = action[0];
                step([action componentsJoinedByString:@" "]);
                if ([op isEqualToString:@"press"]) {
                    if ([action[1] isEqualToString:@"Create new"]) press(waitName(action[1], @"AXCheckBox", NO));
                    else press(mongoControl(action[1]));
                }
                else if ([op isEqualToString:@"pick"]) chooseFixture(action[1], action[2], action[3], root);
                else if ([op isEqualToString:@"text"]) waitName(action[1], nil, NO);
                else if ([op isEqualToString:@"checked"]) {
                    id radio = waitName(action[1], @"AXRadioButton", NO);
                    require([attribute((__bridge AXUIElementRef)radio, kAXValueAttribute) boolValue], @"Requested access was not selected.");
                } else if ([op isEqualToString:@"receipt"]) captureReceipt(action, root);
                else if ([op isEqualToString:@"observe"]) databaseCheckpoint(root, action[1]);
                else if ([op isEqualToString:@"screenshot"]) screenshot([root stringByAppendingPathComponent:@"receipt.png"]);
                else if ([op isEqualToString:@"retired"]) {
                    // Returning to the owned window triggers the normal foreground file-identity check.
                    AXUIElementRef window = (__bridge AXUIElementRef)waitName(@"DataStratum", @"AXWindow", NO);
                    require(AXUIElementSetAttributeValue(window, kAXMinimizedAttribute, kCFBooleanTrue) == kAXErrorSuccess,
                            @"Cannot minimize the owned application window.");
                    nap(.4);
                    require(AXUIElementSetAttributeValue(window, kAXMinimizedAttribute, kCFBooleanFalse) == kAXErrorSuccess,
                            @"Cannot restore the owned application window.");
                    raiseWorkbench();
                    waitName(@"Session closed", nil, NO);
                } else if ([op isEqualToString:@"restart"]) { closeProduct(); app = NULL; sqliteLaunch(binary, root); }
                else require(NO, @"Unknown SQLite acceptance step.");
            }
        } @catch (NSException *error) {
            fprintf(stderr, "SQLite acceptance failed at %s: %s\n", stage.UTF8String, error.reason.UTF8String);
            if (!inSystemPicker) dumpWindow();
            closeProduct(); return 1;
        }
        closeProduct();
        return 0;
    }
}
