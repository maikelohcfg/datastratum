// Select the actual WebKit table exposed to macOS, then read native cells from the indicated row.
static void catalogRows(NSString *object, NSNumber *count, NSArray *expected) {
    NSString *label = [@"Column structure of " stringByAppendingString:object];
    if ([object isEqualToString:@"fixture  tag"]) label = [label stringByAppendingString:@" · 2 spaces at character 8"];
    NSString *flat = [label stringByReplacingOccurrencesOfString:@"  " withString:@" "];
    id table = await(label, ^id {
        return lookup(label,@"AXTable",NO) ?: (![flat isEqualToString:label] ? lookup(flat,@"AXTable",NO) : nil);
    });
    __block NSString *observed = nil;
    @try { await([@"the exact native table cells for " stringByAppendingString:object], ^id {
        NSArray *rows = attribute((__bridge AXUIElementRef)table, kAXRowsAttribute);
        observed = [NSString stringWithFormat:@"%lu rows", (unsigned long)rows.count];
        if (rows.count != count.unsignedIntegerValue && rows.count != count.unsignedIntegerValue + 1) return nil;
        NSUInteger first = rows.count - count.unsignedIntegerValue;
        for (NSArray *column in expected) {
            NSUInteger index = ([column[0] unsignedIntegerValue] - 1) % 50 + first;
            NSArray *cells = attribute((__bridge AXUIElementRef)rows[index], kAXChildrenAttribute);
            observed = [NSString stringWithFormat:@"row %@ exposes %lu cells", column[0], (unsigned long)cells.count];
            if (cells.count != 5) return nil;
            NSArray *values = @[[column[0] stringValue], column[1], column[2], column[3]];
            for (NSUInteger i = 0; i < values.count; i++) {
                NSMutableString *value = [NSMutableString string];
                mongoText((__bridge AXUIElementRef)cells[i], value, 0);
                if (![value isEqualToString:values[i]]) {
                    observed = [NSString stringWithFormat:@"row %@ cell %lu reports %@", column[0],(unsigned long)i,value];
                    return nil;
                }
            }
            if ([column[1] isEqualToString:@"field  label"] &&
                !within(@[cells[1]], ^BOOL(AXUIElementRef element) {
                    return named(element,@"field label · 2 spaces at character 6",NO) ||
                        named(element,@"field  label · 2 spaces at character 6",NO);
                }, YES).count) return nil;
            BOOL primary = column[4] != NSNull.null;
            NSString *keyLabel = primary ? [NSString stringWithFormat:@"PRIMARY KEY · position %@", column[4]]
                                         : @"No visible primary-key membership";
            BOOL keyNamed = within(@[cells[4]], ^BOOL(AXUIElementRef element) { return named(element,keyLabel,NO); }, YES).count > 0;
            observed = [NSString stringWithFormat:@"row %@ membership renders %@", column[0],keyText(cells[4])];
            if (!keyNamed && (primary || ![keyText(cells[4]) isEqualToString:@"—"])) return nil;
        }
        return @YES;
    }); } @catch (NSException *error) {
        fprintf(stderr,"Native fixture table %s: %s\n",object.UTF8String,observed.UTF8String ?: "missing");
        @throw error;
    }
}

static id catalogPagerButton(id group, NSString *label) {
    return within(@[group], ^BOOL(AXUIElementRef e) {
        return [role(e) isEqualToString:@"AXButton"] && named(e,label,NO);
    }, YES).firstObject;
}

static NSString *catalogPager(NSString *label) {
    NSString *area = [label containsString:@"visible column"] ? @"columns" : @"objects";
    NSString *previous = [@"Previous " stringByAppendingString:area], *next = [@"Next " stringByAppendingString:area];
    NSInteger page = [[label componentsSeparatedByString:@" "].lastObject integerValue];
    NSInteger limit = [area isEqualToString:@"columns"] ? 50 : 25;
    require(page == 1 || page == 2, @"The fixture has exactly two pages.");
    await([@"native pager group " stringByAppendingString:label], ^id {
        id group = lookup(label,@"AXGroup",NO);
        if (!group) return nil;
        id back = catalogPagerButton(group,previous), forward = catalogPagerButton(group,next);
        if (!back || !forward) return nil;
        BOOL canGoBack = [attribute((__bridge AXUIElementRef)back,kAXEnabledAttribute) boolValue];
        BOOL canGoForward = [attribute((__bridge AXUIElementRef)forward,kAXEnabledAttribute) boolValue];
        return canGoBack == (page == 2) && canGoForward == (page == 1 && label.integerValue == limit) ? @YES : nil;
    });
    step([@"Verified named native pager " stringByAppendingString:label]);
    return area;
}

static void exerciseMysqlCatalog(NSString *shot) {
    NSString *directory = NSProcessInfo.processInfo.environment[@"DS_PROOF_CATALOG_DIRECTORY"];
    require([directory.lastPathComponent isEqualToString:@"gui"], @"Use the private relational catalog fixture.");
    connectMysqlProfile(YES);
    NSMutableDictionary *pagerNames = [NSMutableDictionary dictionary];
    for (NSArray *action in keyRecipe(directory, @"steps.json")) {
        NSString *op = action[0];
        if ([op isEqualToString:@"text"] && [action[1] containsString:@" · Page "]) {
            pagerNames[catalogPager(action[1])] = action[1];
        } else if ([op isEqualToString:@"text"] || [op isEqualToString:@"present"]) {
            waitName(action[1], [op isEqualToString:@"present"] ? @"AXButton" : nil, NO);
        } else if ([op isEqualToString:@"open-spaced"]) {
            id ordinary = waitName(@"Inspect table fixture tag",@"AXButton",NO);
            id precise = await(@"the independently named table with two spaces at character 8", ^id {
                return lookup(@"Inspect table fixture  tag · 2 spaces at character 8",@"AXButton",NO) ?:
                    lookup(@"Inspect table fixture tag · 2 spaces at character 8",@"AXButton",NO);
            });
            require(![ordinary isEqual:precise], @"The two space-distinct tables share one native control.");
            press(precise);
        } else if ([op isEqualToString:@"heading"]) {
            await(@"the selected object's exact rendered heading", ^id {
                id heading = keyDOM(@"detail-title");
                return [role((__bridge AXUIElementRef)heading) isEqualToString:@"AXHeading"] &&
                    (named((__bridge AXUIElementRef)heading,@"fixture tag · 2 spaces at character 8",NO) ||
                     named((__bridge AXUIElementRef)heading,@"fixture  tag · 2 spaces at character 8",NO)) &&
                    [keyText(heading) isEqualToString:action[1]] ? @YES : nil;
            });
        } else if ([op isEqualToString:@"press"]) {
            if ([action[1] hasPrefix:@"Previous "] || [action[1] hasPrefix:@"Next "]) {
                NSString *area = [action[1] componentsSeparatedByString:@" "].lastObject;
                id group = waitName(pagerNames[area],@"AXGroup",NO);
                id button = catalogPagerButton(group,action[1]);
                require(button != nil, @"The catalog pagination control did not belong to its named group.");
                press(button);
            } else press(mongoControl(action[1]));
        } else if ([op isEqualToString:@"tab"]) {
            id tab = await(action[1], ^id {
                return lookup(action[1],@"AXRadioButton",NO) ?: lookup(action[1],@"AXTabButton",NO);
            });
            press(tab);
        } else if ([op isEqualToString:@"absent"]) {
            require(!lookup(action[1],nil,NO), [@"A retired table or out-of-page object remained visible: " stringByAppendingString:action[1]]);
        } else if ([op isEqualToString:@"rows"]) {
            catalogRows(action[1], action[2], action[3]);
        } else if ([op isEqualToString:@"checkpoint"]) {
            databaseCheckpoint(directory, action[1]);
        } else if ([op isEqualToString:@"screenshot"]) {
            if (shot) screenshot(action.count > 1 && [action[1] isEqualToString:@"identifiers"]
                ? [directory stringByAppendingPathComponent:@"identifiers.png"] : shot);
        } else {
            require(NO, @"Unknown relational catalog proof step.");
        }
    }
}
