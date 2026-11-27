// Shared recipe, real AppKit credentials, WKWebView AX controls and the packaged Monaco editor.
static id mysqlTextArea(NSNumber *number) {
    return waitName([NSString stringWithFormat:@"SQL editor Query %@", number], @"AXTextArea", YES);
}

static id mysqlResultCell(NSString *label) {
    return await([@"native SQL cell " stringByAppendingString:label], ^id {
        id grid = lookup(@"Read-only query result",nil,NO);
        return grid ? within(@[grid], ^BOOL(AXUIElementRef item) {
            return [role(item) isEqualToString:@"AXCell"] && named(item,label,NO);
        },YES).firstObject : nil;
    });
}

static void exerciseMysqlSql(NSString *shot) {
    NSString *directory = NSProcessInfo.processInfo.environment[@"DS_PROOF_CATALOG_DIRECTORY"];
    require([directory.lastPathComponent isEqualToString:@"gui"], @"Use the dedicated SQL fixture.");
    connectMysqlProfile(YES);
    for (NSArray *action in keyRecipe(directory, @"steps.json")) {
        NSString *op = action[0];
        if ([op isEqualToString:@"write"]) {
            step([NSString stringWithFormat:@"Entering the fixture SQL in Query %@", action[1]]);
            fill(mysqlTextArea(action[1]),action[2]);
        } else if ([op isEqualToString:@"source"] || [op isEqualToString:@"formatted"]) {
            id editor = mysqlTextArea(action[1]);
            NSString *value = selectedSource(editor);
            if ([op isEqualToString:@"source"]) {
                require([value isEqualToString:action[2]], @"The editor did not retain the exact authored SQL.");
            } else {
                require(![value isEqualToString:action[2]] && [[value componentsSeparatedByString:@"\n"] count] > 3 &&
                    [value containsString:@"fixture_type_samples"], @"Formatting did not reflow the fixture SQL.");
            }
            key(126,kCGEventFlagMaskCommand);
        } else if ([op isEqualToString:@"end"] || [op isEqualToString:@"select"]) {
            focus(mysqlTextArea(action[1]));
            if ([op isEqualToString:@"end"]) key(125,kCGEventFlagMaskCommand);
            else {
                key(126,kCGEventFlagMaskCommand);
                for (NSInteger i=0; i<[action[2] integerValue]; i++) key(125,kCGEventFlagMaskShift);
            }
        } else if ([op isEqualToString:@"tab"]) {
            id tab = await(action[1], ^id {
                return lookup(action[1],@"AXRadioButton",NO) ?: lookup(action[1],@"AXTabButton",NO);
            });
            press(tab);
        } else if ([op isEqualToString:@"text"]) {
            waitName(action[1],nil,NO);
        } else if ([op isEqualToString:@"press"]) {
            step([@"Using " stringByAppendingString:action[1]]);
            id button = await(action[1], ^id {
                return matches(^BOOL(AXUIElementRef e) {
                    return ([role(e) isEqualToString:@"AXButton"] || [role(e) isEqualToString:@"AXPopUpButton"])
                        && named(e,action[1],NO) && [attribute(e,kAXEnabledAttribute) boolValue];
                },YES).firstObject;
            });
            press(button);
        } else if ([op isEqualToString:@"cell"]) {
            mysqlResultCell(action[1]);
        } else if ([op isEqualToString:@"inspect"]) {
            id cell = mysqlResultCell(action[1]);
            focus(cell);
            key(36,0);
            id inspector = waitName(@"Inspect value",@"AXGroup",NO);
            await(@"the original native decimal in the exact value inspector", ^id {
                return within(@[inspector], ^BOOL(AXUIElementRef e) { return named(e,action[2],NO); },YES).firstObject;
            });
        } else if ([op isEqualToString:@"checkpoint"]) {
            databaseCheckpoint(directory, action[1]);
        } else if ([op isEqualToString:@"screenshot"]) {
            screenshot(shot);
        } else {
            require(NO,@"Unknown SQL editor acceptance step.");
        }
    }
}
