// Included by macos-sql-ui.m to share its PID-bound input and Accessibility helpers.
static id mongoControl(NSString *label) {
    return await(label, ^id {
        return matches(^BOOL(AXUIElementRef e) {
            return [@[@"AXButton", @"AXRadioButton", @"AXTabButton", @"AXPopUpButton", @"AXMenuButton"] containsObject:role(e)]
                && named(e, label, NO) && [attribute(e, kAXEnabledAttribute) boolValue];
        }, YES).firstObject;
    });
}

static void editSavedProfile(NSString *name) {
    press(mongoControl([@"Actions for " stringByAppendingString:name]));
    press(waitName(@"Edit profile…", nil, NO));
}

static void mongoOpen(NSString *collection) {
    NSString *label = [NSString stringWithFormat:@"Open %@ collection", collection];
    if (!lookup(label, @"AXButton", NO)) press(mongoControl(@"Collection catalog"));
    press(mongoControl(label));
}

static id mongoDocument(NSUInteger ordinal, NSUInteger idValue) {
    NSString *label = [NSString stringWithFormat:@"Document %lu, _id %024lx", ordinal, idValue];
    return waitName(label, nil, YES);
}

static void mongoMessage(NSString *fragment) {
    await(fragment, ^id {
        return matches(^BOOL(AXUIElementRef e) {
            for (NSString *label in names(e))
                if ([label.lowercaseString containsString:fragment]) return YES;
            return NO;
        }, YES).firstObject;
    });
}

static void mongoChoose(id item) {
    AXUIElementRef element = (__bridge AXUIElementRef)item;
    CFArrayRef actions = NULL;
    AXUIElementCopyActionNames(element, &actions);
    NSArray *supported = CFBridgingRelease(actions);
    if ([supported containsObject:(__bridge NSString *)kAXPressAction]) {
        press(item);
    } else {
        focus(item);
        key(36, 0);
    }
}

static void mongoField(NSString *field, NSString *type, NSString *value) {
    id table = waitName(@"BSON fields and exact values", @"AXTable", NO);
    await([NSString stringWithFormat:@"the %@ field with its native type and value", field], ^id {
        return within(@[table], ^BOOL(AXUIElementRef element) {
            if (![role(element) isEqualToString:@"AXRow"]) return NO;
            NSArray *scope = @[(__bridge id)element];
            for (NSString *part in value ? @[field, type, value] : @[field, type]) {
                if (!within(scope, ^BOOL(AXUIElementRef e) {
                    return named(e, part, NO) || ([part isEqualToString:field] && named(e, [@"Select field " stringByAppendingString:field], NO));
                }, YES).count) return NO;
            }
            return YES;
        }, YES).firstObject;
    });
}

// A WebKit <pre> can expose either a single text value or several text runs.
static void mongoText(AXUIElementRef element, NSMutableString *result, NSUInteger depth) {
    if (depth > 32 || result.length > 32000) return;
    NSArray *children = attribute(element, kAXChildrenAttribute);
    if (children.count && ![role(element) isEqualToString:@"AXStaticText"]) {
        for (id child in children) mongoText((__bridge AXUIElementRef)child, result, depth + 1);
    } else {
        NSString *value = string(attribute(element, kAXValueAttribute));
        [result appendString:value.length ? value : string(attribute(element, kAXTitleAttribute))];
    }
}

static void mongoCanonical(void) {
    press(mongoControl(@"Canonical Extended JSON"));
    await(@"the selected document's exact canonical Extended JSON", ^id {
        return matches(^BOOL(AXUIElementRef e) {
            NSString *kind = role(e);
            BOOL namedPanel = named(e, @"Canonical Extended JSON", NO) &&
                ![@[@"AXRadioButton", @"AXTabButton", @"AXButton"] containsObject:kind];
            if (!namedPanel && ![kind isEqualToString:@"AXStaticText"]) return NO;
            NSMutableString *text = [NSMutableString string];
            mongoText(e, text, 0);
            if (![text containsString:@"\"$numberLong\""] || ![text containsString:@"\"opaque\""]) return NO;
            NSUInteger start = [text rangeOfString:@"{"].location;
            if (start == NSNotFound) return NO;
            NSData *json = [[text substringFromIndex:start] dataUsingEncoding:NSUTF8StringEncoding];
            id doc = [NSJSONSerialization JSONObjectWithData:json options:0 error:nil];
            return [doc isKindOfClass:NSDictionary.class] &&
                [doc[@"_id"] isEqual:@{@"$oid": @"000000000000000000000001"}] &&
                [doc[@"wide"] isEqual:@{@"$numberLong": @"9007199254740993"}] &&
                [doc[@"amount"] isEqual:@{@"$numberDecimal": @"12345678901234567890.2300"}] &&
                [doc[@"at"] isEqual:@{@"$date": @{@"$numberLong": @"-1234567890"}}] &&
                [doc[@"opaque"] isEqual:@{@"$binary": @{@"base64": @"AP8q", @"subType": @"80"}}] &&
                [doc[@"literal"] isEqual:@{@"$numberLong": @"7"}];
        }, YES).firstObject;
    });
    press(mongoControl(@"Fields"));
}

static NSArray<NSString *> *mongoReceipt(void) {
    NSString *dir = NSProcessInfo.processInfo.environment[@"DATASTRATUM_STATE_DIR"];
    NSTask *task = [NSTask new];
    task.executableURL = [NSURL fileURLWithPath:@"/usr/bin/sqlite3"];
    NSString *query = @"SELECT count(*),coalesce((SELECT session_id FROM operation WHERE actor='desktop' AND "
        "action='document_browse' ORDER BY rowid DESC LIMIT 1),'') FROM operation "
        "WHERE actor='desktop' AND action='document_browse';";
    task.arguments = @[@"-readonly", [dir stringByAppendingPathComponent:@"activity.sqlite"], query];
    NSPipe *pipe = [NSPipe pipe];
    task.standardOutput = pipe;
    NSError *error = nil;
    require([task launchAndReturnError:&error], @"Could not read the desktop's private fixture receipt.");
    NSData *data = [pipe.fileHandleForReading readDataToEndOfFile];
    [task waitUntilExit];
    require(task.terminationStatus == 0, @"Could not confirm the native desktop read receipt.");
    NSString *value = [[NSString alloc] initWithData:data encoding:NSUTF8StringEncoding];
    NSArray *parts = [[value stringByTrimmingCharactersInSet:NSCharacterSet.whitespaceAndNewlineCharacterSet]
                      componentsSeparatedByString:@"|"];
    require(parts.count == 2 && [[NSUUID alloc] initWithUUIDString:parts[1]] != nil,
            @"Expected a native document-browse receipt for the fixture session.");
    return parts;
}

static void mongoReplaceText(NSString *label, NSString *kind, NSString *value) {
    id control = focus(waitName(label, kind, NO));
    AXUIElementRef e = (__bridge AXUIElementRef)control;
    NSString *previous = string(attribute(e, kAXValueAttribute));
    if (previous.length) {
        CFRange all = CFRangeMake(0, previous.length);
        AXValueRef selection = AXValueCreate(kAXValueTypeCFRange, &all);
        AXUIElementSetAttributeValue(e, kAXSelectedTextRangeAttribute, selection);
        CFRelease(selection);
        await(@"the complete existing filter input to be selected", ^id {
            id raw = attribute(e, kAXSelectedTextRangeAttribute);
            CFRange range;
            if (raw && AXValueGetValue((__bridge AXValueRef)raw, kAXValueTypeCFRange, &range)
                && range.location == 0 && range.length == (CFIndex)previous.length) return @YES;
            key(0, kCGEventFlagMaskCommand);
            return nil;
        });
        key(51, 0); // Delete the selected text and observe the empty field before typing.
        await(@"an empty native filter input", ^id {
            return string(attribute(e, kAXValueAttribute)).length == 0 ? @YES : nil;
        });
    }
    insertLine(value);
    await(@"the exact replacement text in the filter input", ^id {
        return [string(attribute(e, kAXValueAttribute)) isEqualToString:value] ? @YES : nil;
    });
}

static void mongoFilter(NSString *field, NSString *value) {
    NSArray *before = mongoReceipt();
    press(mongoControl(@"Filter…"));
    mongoReplaceText(@"Top-level field", @"AXTextField", field);
    // WebKit exposes aria-pressed buttons as checkboxes in the AX tree.
    press(waitName(@"Extended JSON", @"AXCheckBox", NO));
    mongoReplaceText(@"Canonical Extended JSON value", @"AXTextArea", value);
    id apply = mongoControl(@"Apply filter");
    require([before isEqual:mongoReceipt()], @"Typing into the filter dispatched a native read before Apply.");
    press(apply);
    await(@"one native read after Apply filter", ^id {
        return [mongoReceipt()[0] integerValue] > [before[0] integerValue] ? @YES : nil;
    });
}

static NSArray<NSString *> *mongoOptions(void) {
    id list = lookup(@"Page documents", nil, NO);
    if (!list) return @[];
    NSMutableOrderedSet<NSString *> *options = [NSMutableOrderedSet orderedSet];
    within(@[list], ^BOOL(AXUIElementRef e) {
        for (NSString *label in names(e))
            if ([label hasPrefix:@"Document "] && [label containsString:@", _id "]) [options addObject:label];
        return NO;
    }, NO);
    return options.array;
}

static void mongoFilterDiagnostic(void) {
    fprintf(stderr, "Filter diagnostics: %lu visible document options. ", (unsigned long)mongoOptions().count);
    for (NSString *label in @[@"Filter documents", @"Apply filter", @"Clear filter", @"1 document",
                             @"No matching documents", @"Collection read failed", @"Collection session changed",
                             @"numeric = {\"$numberLong\":\"7\"}", @"All documents"]) {
        if (lookup(label, nil, NO)) fprintf(stderr, "[%s] ", label.UTF8String);
    }
    fprintf(stderr, "\n");
}

static CGSize mongoWindowSize(void) {
    id window = [attribute(app, kAXWindowsAttribute) firstObject];
    id result = attribute((__bridge AXUIElementRef)window, kAXSizeAttribute);
    CGSize size = CGSizeZero;
    require(result && AXValueGetValue((__bridge AXValueRef)result, kAXValueTypeCGSize, &size),
            @"Could not read the owned window's size.");
    return size;
}

static void mongoResize(CGSize size) {
    id window = [attribute(app, kAXWindowsAttribute) firstObject];
    AXValueRef value = AXValueCreate(kAXValueTypeCGSize, &size);
    AXError error = AXUIElementSetAttributeValue((__bridge AXUIElementRef)window, kAXSizeAttribute, value);
    CFRelease(value);
    require(error == kAXErrorSuccess, @"Could not resize the packaged window.");
    await(@"the requested native window width", ^id {
        return fabs(mongoWindowSize().width - size.width) <= 2 ? @YES : nil;
    });
}

static void exerciseMongo(NSString *screenshotPath) {
    step(@"Reading the collection catalog with the collection-scoped fixture account");
    press(mongoControl(@"Collection catalog"));
    mongoControl(@"Open activity collection");
    for (NSString *name in @[@"private_collection_sentinel", @"view_should_stay_hidden"]) {
        require(!lookup([NSString stringWithFormat:@"Open %@ collection", name], nil, NO),
                @"The catalog disclosed a hidden collection or a view.");
    }
    mongoOpen(@"activity");
    mongoChoose(mongoDocument(1, 1));
    mongoField(@"_id", @"ObjectId", @"000000000000000000000001");
    mongoField(@"wide", @"Int64", @"9007199254740993");
    mongoField(@"negative", @"Int64", @"-9007199254740993");
    mongoField(@"amount", @"Decimal128", @"12345678901234567890.2300");
    mongoField(@"at", @"Date", nil);
    mongoField(@"opaque", @"Binary", @"00 FF 2A");
    mongoField(@"literal", @"Document", nil);
    mongoField(@"numeric", @"Int64", @"7");
    mongoField(@"optional", @"Null", nil);
    mongoCanonical();
    screenshot(screenshotPath);

    step(@"Applying typed filters and inspecting empty results");
    mongoFilter(@"numeric", @"{\"$numberLong\":\"7\"}");
    @try {
        await(@"the single filtered native document in the page list", ^id {
            NSArray *options = mongoOptions();
            return options.count == 1 && [options[0] hasPrefix:@"Document 1, _id 000000000000000000000001"] ? options : nil;
        });
    } @catch (NSException *error) { mongoFilterDiagnostic(); @throw; }
    mongoDocument(1, 1);
    mongoFilter(@"literal.path", @"\"nested\"");
    waitName(@"No matching documents", nil, NO);
    press(mongoControl(@"Clear filter"));
    mongoDocument(6, 6);
    mongoOpen(@"empty_collection");
    waitName(@"No documents on this read", nil, NO);
    mongoOpen(@"counts_only");
    waitName(@"Read permission denied", nil, NO);
    await(@"permission denial with native code 13", ^id {
        return matches(^BOOL(AXUIElementRef e) {
            for (NSString *label in names(e))
                if ([label containsString:@"13"] && [label.lowercaseString containsString:@"code"]) return YES;
            return NO;
        }, YES).firstObject;
    });

    step(@"Inspecting intact documents at the wire and raw BSON size boundaries");
    mongoOpen(@"bounded");
    mongoDocument(1, 1);
    mongoMessage(@"byte budget");
    press(mongoControl(@"Next row page"));
    mongoDocument(3, 3);
    mongoOpen(@"oversized");
    mongoDocument(1, 1);
    mongoMessage(@"oversized document");
    mongoChoose(mongoDocument(1, 1));
    mongoField(@"_id", @"ObjectId", @"000000000000000000000001");
    id next = lookup(@"Next row page", @"AXButton", NO);
    require(!next || ![attribute((__bridge AXUIElementRef)next, kAXEnabledAttribute) boolValue],
            @"An oversized document allowed advancing past an unread record.");

    step(@"Paging by key in both directions, refreshing and browsing at the native minimum width");
    mongoOpen(@"multi_batch");
    mongoDocument(1, 1);
    NSArray *first = mongoReceipt();
    press(mongoControl(@"Next row page"));
    mongoDocument(26, 26);
    NSArray *second = mongoReceipt();
    require([first[1] isEqual:second[1]] && [second[0] integerValue] > [first[0] integerValue],
            @"Next page did not belong to the same audited collection session.");
    mongoDocument(37, 37);
    press(mongoControl(@"Previous row page"));
    mongoDocument(1, 1);
    mongoDocument(25, 25);
    NSArray *previous = mongoReceipt();
    require([first[1] isEqual:previous[1]] && [previous[0] integerValue] > [second[0] integerValue],
            @"Previous page did not belong to the same audited collection session.");
    press(mongoControl(@"Next row page"));
    mongoDocument(26, 26);
    press(mongoControl(@"Refresh"));
    mongoDocument(1, 1);
    require(![first[1] isEqual:mongoReceipt()[1]], @"Refresh reused the prior collection session.");
    mongoChoose(mongoDocument(1, 1));
    mongoField(@"_id", @"ObjectId", @"000000000000000000000001");
    CGSize wide = mongoWindowSize();
    mongoResize(CGSizeMake(760, wide.height));
    @try {
        // An explicitly opened document stays active when the window narrows.
        press(mongoControl(@"Back to documents"));
        await(@"a compact list with the inspector hidden", ^id {
            return !lookup(@"BSON fields and exact values", @"AXTable", NO) && lookup(@"Page documents", nil, NO) ? @YES : nil;
        });
        mongoChoose(mongoDocument(2, 2));
        id back = mongoControl(@"Back to documents");
        mongoField(@"_id", @"ObjectId", @"000000000000000000000002");
        press(back);
    } @catch (NSException *error) {
        fprintf(stderr, "Compact state: window %.0f points, list %d, inspector %d, back %d.\n",
                mongoWindowSize().width, lookup(@"Page documents", nil, NO) != nil,
                lookup(@"BSON fields and exact values", @"AXTable", NO) != nil,
                lookup(@"Back to documents", nil, NO) != nil);
        @throw;
    }
    mongoDocument(2, 2);
    mongoResize(wide);
}
