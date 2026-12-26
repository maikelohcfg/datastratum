static id keyDOM(NSString *identifier) {
    return matches(^BOOL(AXUIElementRef e) {
        return [string(attribute(e, CFSTR("AXDOMIdentifier"))) isEqualToString:identifier];
    }, YES).firstObject;
}

static NSString *keyText(id item) {
    if (!item) return nil;
    NSMutableString *text = [NSMutableString string];
    mongoText((__bridge AXUIElementRef)item, text, 0);
    return [text stringByTrimmingCharactersInSet:NSCharacterSet.whitespaceAndNewlineCharacterSet];
}

static void keyList(NSArray *expected, NSUInteger batch) {
    await(@"the returned fixture keys and visible scan batch", ^id {
        id list = keyDOM(@"key-list");
        if (!list) return expected.count ? nil : @YES;
        NSMutableArray *entries = [NSMutableArray array];
        // The listbox's option objects carry the byte-safe accessible name; ignore their visual descendants.
        for (id item in attribute((__bridge AXUIElementRef)list, kAXChildrenAttribute)) {
            for (NSString *label in names((__bridge AXUIElementRef)item)) {
                if ([label hasSuffix:@" bytes"] || [label hasSuffix:@" byte"]) {
                    [entries addObject:label];
                    break;
                }
            }
        }
        if (!batch) return [[entries sortedArrayUsingSelector:@selector(compare:)]
            isEqualToArray:[expected sortedArrayUsingSelector:@selector(compare:)]] ? @YES : nil;
        if (!entries.count || ![[NSSet setWithArray:entries] isSubsetOfSet:[NSSet setWithArray:expected]]) return nil;
        NSString *number = [NSString stringWithFormat:@"Batch %lu · Server return order",(unsigned long)batch];
        NSString *count = [NSString stringWithFormat:@"%lu key %@ returned",(unsigned long)entries.count,entries.count == 1 ? @"entry" : @"entries"];
        BOOL numberShown = [keyText(keyDOM(@"batch-label")) isEqualToString:number] || lookup(number,nil,NO);
        BOOL countShown = [keyText(keyDOM(@"page-count")) isEqualToString:count] || lookup(count,nil,NO);
        BOOL canAdvance = batch != 1 || [keyText(keyDOM(@"cursor-label")) isEqualToString:@"Cursor available"] || lookup(@"Cursor available",nil,NO);
        return numberShown && countShown && canAdvance ? @YES : nil;
    });
}

static NSArray *keyRecipe(NSString *directory, NSString *filename) {
    NSData *data = [NSData dataWithContentsOfFile:[directory stringByAppendingPathComponent:filename]];
    id values = data ? [NSJSONSerialization JSONObjectWithData:data options:0 error:nil] : nil;
    require([values isKindOfClass:NSArray.class], @"The private key-browser fixture did not provide its expected cases.");
    return values;
}

static void exerciseKeyBrowser(NSString *shot) {
    NSString *directory = NSProcessInfo.processInfo.environment[@"DS_PROOF_KEY_DIRECTORY"];
    require([directory.lastPathComponent isEqualToString:@"gui"], @"Use the dedicated key fixture.");
    (void)mongoControl(@"Browse keys"); // Wait before the recipe checks for unsolicited scans.
    for (NSArray *action in keyRecipe(directory, @"steps.json")) {
        NSString *kind = action.firstObject;
        if ([kind isEqualToString:@"press"] || [kind isEqualToString:@"select"]) {
            if ([kind isEqualToString:@"select"] || [action[1] isEqualToString:@"Key bytes"])
                mongoChoose(waitName(action[1], nil, NO));
            else press(mongoControl(action[1]));
        } else if ([kind isEqualToString:@"input"]) {
            profileText(action[1], action[2], action[3]);
        } else if ([kind isEqualToString:@"text"]) {
            mongoMessage([action[1] lowercaseString]);
        } else if ([kind isEqualToString:@"value"]) {
            await(action[1], ^id {
                return [keyText(keyDOM(action[1])) isEqualToString:action[2]] || lookup(action[2], nil, NO) ? @YES : nil;
            });
        } else if ([kind isEqualToString:@"positive-ttl"]) {
            await(@"a live positive millisecond PTTL", ^id {
                return matches(^BOOL(AXUIElementRef e) {
                    for (NSString *label in names(e)) {
                        if ([label hasPrefix:@"PTTL → "]) {
                            long long value = [[label substringFromIndex:@"PTTL → ".length] longLongValue];
                            if (value > 0 && value <= 600000) return YES;
                        }
                    }
                    return NO;
                }, YES).firstObject;
            });
        } else if ([kind isEqualToString:@"disabled"]) {
            id item = waitName(action[1], nil, NO);
            require(![attribute((__bridge AXUIElementRef)item, kAXEnabledAttribute) boolValue], @"Invalid UTF-8 should disable its representation.");
        } else if ([kind isEqualToString:@"absent"]) {
            require(!keyDOM(action[1]), @"An unavailable key value retained its old byte panel.");
            require(!lookup(@"Returned hexadecimal bytes", @"AXTable", NO), @"An unavailable key retained its old hexadecimal table.");
        } else if ([kind isEqualToString:@"list"] || [kind isEqualToString:@"members"]) {
            keyList(action[1],0);
        } else if ([kind isEqualToString:@"batch"]) {
            keyList(keyRecipe(directory, @"allowed.json"),[action[1] unsignedIntegerValue]);
        } else if ([kind isEqualToString:@"checkpoint"]) {
            NSString *stem = [directory stringByAppendingPathComponent:action[1]];
            require([NSFileManager.defaultManager createFileAtPath:[stem stringByAppendingPathExtension:@"request"]
                contents:NSData.data attributes:nil], @"Could not signal the private key fixture.");
            NSDate *until = [NSDate dateWithTimeIntervalSinceNow:36];
            while (![NSFileManager.defaultManager fileExistsAtPath:[stem stringByAppendingPathExtension:@"ok"]]) {
                require(until.timeIntervalSinceNow > 0 && ![NSFileManager.defaultManager fileExistsAtPath:
                    [directory stringByAppendingPathComponent:@"abort"]], @"Missing independent key-server observation.");
                nap(.1);
            }
        } else if ([kind isEqualToString:@"screenshot"]) {
            screenshot(shot);
        } else {
            require(NO, @"Unexpected key browser fixture action.");
        }
    }
}
