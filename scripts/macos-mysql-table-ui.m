// Exercise the selected catalog object's Data tab using the packaged WebView's native controls.
static id mysqlDataCell(NSString *label) {
    return await(label, ^id {
        id grid = lookup(@"Table data rows", @"AXTable", NO);
        if (!grid) return nil;
        return within(@[grid], ^BOOL(AXUIElementRef e) {
            return [role(e) isEqualToString:@"AXCell"] && named(e, label, NO);
        }, YES).firstObject;
    });
}

static void exerciseMysqlTable(NSString *shot) {
    NSString *directory = NSProcessInfo.processInfo.environment[@"DS_PROOF_CATALOG_DIRECTORY"];
    require([directory.lastPathComponent isEqualToString:@"gui"], @"Use the isolated Table Data fixture.");
    connectMysqlProfile(YES);
    for (NSArray *action in keyRecipe(directory, @"steps.json")) {
        NSString *op = action[0];
        if ([op isEqualToString:@"press"]) {
            step([@"Using " stringByAppendingString:action[1]]);
            press(mongoControl(action[1]));
        } else if ([op isEqualToString:@"cell"] || [op isEqualToString:@"edit"] || [op isEqualToString:@"inspect"]) {
            id cell = mysqlDataCell(action[1]);
            if (![op isEqualToString:@"cell"]) {
                focus(cell);
                key([op isEqualToString:@"edit"] ? 120 : 36, 0);  // F2 or Return on this cell.
            }
        } else if ([op isEqualToString:@"cell-value"]) {
            NSString *prefix = [action[1] stringByAppendingString:@", row "];
            NSString *suffix = [@", " stringByAppendingString:action[2]];
            await([@"the paged primary key " stringByAppendingString:action[2]], ^id {
                id table = lookup(@"Table data rows", @"AXTable", NO);
                return table ? within(@[table], ^BOOL(AXUIElementRef e) {
                    if (![role(e) isEqualToString:@"AXCell"]) return NO;
                    for (NSString *name in names(e))
                        if ([name hasPrefix:prefix] && [name hasSuffix:suffix]) return YES;
                    return NO;
                }, YES).firstObject : nil;
            });
        } else if ([op isEqualToString:@"disconnect"]) {
            id state = await(@"disconnection or draft confirmation", ^id {
                return lookup(@"Session disconnected", nil, NO) ?: lookup(@"Disconnect this session?", nil, NO);
            });
            if (!named((__bridge AXUIElementRef)state, @"Session disconnected", NO))
                press(mongoControl(@"Disconnect"));
            waitName(@"Session disconnected", nil, NO);
        } else if ([op isEqualToString:@"dialog"]) {
            id modal = waitName(action[1], @"AXGroup", NO);
            for (NSString *expected in action[2]) {
                await(expected, ^id {
                    return within(@[modal], ^BOOL(AXUIElementRef e) { return named(e, expected, NO); }, YES).firstObject;
                });
            }
        } else if ([op isEqualToString:@"dialog-sql"]) {
            step(@"Checking the reviewed parameterized SQL");
            id modal = waitName(action[1], @"AXGroup", NO);
            NSArray<NSString *> *fragments = action[2];
            await(@"the complete reviewed SQL statement", ^id {
                return within(@[modal], ^BOOL(AXUIElementRef e) {
                    for (NSString *label in names(e)) {
                        NSString *statement = [label stringByReplacingOccurrencesOfString:@"\\s+" withString:@" "
                            options:NSRegularExpressionSearch range:NSMakeRange(0, label.length)];
                        BOOL complete = YES;
                        for (NSString *fragment in fragments) {
                            if (![statement containsString:fragment]) { complete = NO; break; }
                        }
                        if (complete) return YES;
                    }
                    return NO;
                }, YES).firstObject;
            });
        } else if ([op isEqualToString:@"disclose"]) {
            id summary = await(action[1], ^id {
                return lookup(action[1], @"AXDisclosureTriangle", NO) ?: lookup(action[1], @"AXButton", NO);
            });
            press(summary);
        } else if ([op isEqualToString:@"conflict"]) {
            id next = await(@"row conflict or its review action", ^id {
                return lookup(@"Row conflict", @"AXGroup", NO) ?: lookup(@"Resolve conflict", @"AXButton", NO);
            });
            if ([role((__bridge AXUIElementRef)next) isEqualToString:@"AXButton"]) press(next);
            waitName(@"Row conflict", @"AXGroup", NO);
        } else if ([op isEqualToString:@"input"]) {
            profileText(action[1], nil, action[2]);
        } else if ([op isEqualToString:@"escape"]) {
            key(53, 0);
        } else if ([op isEqualToString:@"text"]) {
            waitName(action[1], nil, NO);
        } else if ([op isEqualToString:@"command"]) {
            NSString *command = action[1];
            step([@"Opening the command palette for " stringByAppendingString:command]);
            await(@"the saved change review to close", ^id {
                return lookup(@"Review staged changes", @"AXGroup", NO) ? nil : @YES;
            });
            raiseWorkbench();
            key(40, kCGEventFlagMaskCommand);  // Command+K opens the active workbench palette.
            id search = await(@"the command palette search field", ^id {
                id focused = attribute(app, kAXFocusedUIElementAttribute);
                if (named((__bridge AXUIElementRef)focused, @"Search commands", YES)) return focused;
                return lookup(@"Search commands", @"AXTextField", YES);
            });
            fill(search, command);
            id palette = waitName(@"Command palette", @"AXGroup", NO);
            press(await(command, ^id {
                return within(@[palette], ^BOOL(AXUIElementRef e) {
                    return [role(e) isEqualToString:@"AXButton"] && named(e, command, NO);
                }, YES).firstObject;
            }));
        } else if ([op isEqualToString:@"checkpoint"]) {
            databaseCheckpoint(directory, action[1]);
        } else if ([op isEqualToString:@"screenshot"]) {
            if (shot) screenshot(shot);
        } else {
            require(NO, @"Unknown Table Data acceptance step.");
        }
    }
}
