// Uses the same process-scoped accessibility and keyboard helpers as the packaged MongoDB browser.
static void aggregateJSON(NSString *identifier, NSString *label, id expected) {
    await(label, ^id {
        return matches(^BOOL(AXUIElementRef e) {
            if (![string(attribute(e, CFSTR("AXDOMIdentifier"))) isEqualToString:identifier] && !named(e, label, NO)) return NO;
            NSMutableString *text = [NSMutableString string];
            mongoText(e, text, 0);
            NSData *json = [text dataUsingEncoding:NSUTF8StringEncoding];
            return json && [[NSJSONSerialization JSONObjectWithData:json options:0 error:nil] isEqual:expected];
        }, YES).firstObject;
    });
}

static void aggregateSelect(NSNumber *number) {
    NSString *prefix = [NSString stringWithFormat:@"Inspect group %@,", number];
    mongoChoose(waitName(prefix, nil, YES));
}

static void aggregateGroups(NSArray *documents) {
    await(@"the exact number of typed output documents", ^id {
        id table = lookup(@"Typed aggregation output", @"AXTable", NO);
        if (!table) return nil;
        NSMutableSet *ordinals = [NSMutableSet set];
        within(@[table], ^BOOL(AXUIElementRef e) {
            for (NSString *label in names(e)) {
                if ([label hasPrefix:@"Inspect group "])
                    [ordinals addObject:@([[label substringFromIndex:@"Inspect group ".length] integerValue])];
            }
            return NO;
        }, NO);
        return ordinals.count == documents.count ? @YES : nil;
    });
    for (NSUInteger i = 0; i < documents.count; i++) {
        aggregateSelect(@(i + 1));
        aggregateJSON(@"aggregation-output", @"Canonical Extended JSON output", documents[i]);
    }
}

static void databaseCheckpoint(NSString *directory, NSString *phase) {
    NSString *stem = [directory stringByAppendingPathComponent:phase];
    require([NSFileManager.defaultManager createFileAtPath:[stem stringByAppendingPathExtension:@"request"]
        contents:NSData.data attributes:nil], @"Could not create the private fixture checkpoint.");
    NSDate *deadline = [NSDate dateWithTimeIntervalSinceNow:32];
    while (![NSFileManager.defaultManager fileExistsAtPath:[stem stringByAppendingPathExtension:@"ok"]]) {
        require(deadline.timeIntervalSinceNow > 0 && ![NSFileManager.defaultManager
            fileExistsAtPath:[directory stringByAppendingPathComponent:@"abort"]],
            @"No independent database observation at the fixture checkpoint.");
        nap(.1);
    }
    step([@"Verified independent database checkpoint " stringByAppendingString:phase]);
}

static void exerciseMongoAggregation(NSString *shot) {
    NSString *directory = NSProcessInfo.processInfo.environment[@"DS_PROOF_AGG_DIRECTORY"];
    NSData *data = [NSData dataWithContentsOfFile:[directory stringByAppendingPathComponent:@"steps.json"]];
    NSArray *steps = data ? [NSJSONSerialization JSONObjectWithData:data options:0 error:nil] : nil;
    require([directory.lastPathComponent isEqualToString:@"gui"] && [steps isKindOfClass:NSArray.class] && steps.count > 0,
            @"Use the dedicated read-only aggregation fixture to launch this check.");
    press(mongoControl(@"Collection catalog"));
    for (NSArray *action in steps) {
        NSString *op = action.firstObject;
        if ([op isEqualToString:@"press"]) {
            press(mongoControl(action[1]));
        } else if ([op isEqualToString:@"text"]) {
            mongoMessage([action[1] lowercaseString]);
        } else if ([op isEqualToString:@"fill"]) {
            profileText(action[1], nil, action[2]);
        } else if ([op isEqualToString:@"choose"]) {
            builderChoice(action[1], [action[2] isEqualToString:@"Ascending"] ? 1 : 0, action[2]);
        } else if ([op isEqualToString:@"pipeline"]) {
            aggregateJSON(@"aggregation-code", @"Canonical Extended JSON pipeline", action[1]);
        } else if ([op isEqualToString:@"groups"]) {
            aggregateGroups(action[1]);
        } else if ([op isEqualToString:@"select"]) {
            aggregateSelect(action[1]);
            aggregateJSON(@"aggregation-output", @"Canonical Extended JSON output", action[2]);
        } else if ([op isEqualToString:@"screenshot"]) {
            screenshot(shot);
        } else if ([op isEqualToString:@"no-groups"]) {
            require(!lookup(@"Typed aggregation output", @"AXTable", NO), @"A terminal result kept earlier groups.");
        } else if ([op isEqualToString:@"checkpoint"]) {
            databaseCheckpoint(directory, action[1]);
        } else {
            require(NO, @"Unexpected aggregation acceptance action.");
        }
    }
}
