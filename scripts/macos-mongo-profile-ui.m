// Uses the owned AppKit windows from macos-sql-ui.m and the document assertions in macos-mongo-ui.m.
static NSString *const proofProfile = @"Mac MongoDB fixture";

static void profileText(NSString *label, NSString *identifier, NSString *value) {
    id item = await(label, ^id{
        return matches(^BOOL(AXUIElementRef e) {
            return [@[@"AXTextField", @"AXTextArea", @"AXIncrementor"] containsObject:role(e)] &&
                ([string(attribute(e, CFSTR("AXDOMIdentifier"))) isEqualToString:identifier] || named(e, label, NO));
        }, YES).firstObject;
    });
    AXUIElementRef input = (__bridge AXUIElementRef)focus(item);
    key(0, kCGEventFlagMaskCommand);
    insertLine(value);
    await([@"the entered " stringByAppendingString:label], ^id{
        id raw = attribute(input, kAXValueAttribute);
        if ([raw isKindOfClass:NSNumber.class]) raw = [raw stringValue];
        return [string(raw) isEqualToString:value] ? @YES : nil;
    });
}

static void profilePickCA(NSString *path, NSString *digest) {
    press(mongoControl(@"Transport & trust"));
    inSystemPicker = YES;
    BOOL (^showingOpen)(void) = ^BOOL{ return lookup(@"Open", @"AXButton", NO) != nil; };
    id trigger = mongoControl(@"Choose CA file…");
    AXError status = AXUIElementPerformAction((__bridge AXUIElementRef)trigger, kAXPressAction);
    require(status == kAXErrorSuccess || status == kAXErrorCannotComplete || status == kAXErrorInvalidUIElement,
            @"The certificate picker trigger did not accept its accessibility action.");
    waitName(@"Open", @"AXButton", NO);
    nativePanelNavigation(5, kCGEventFlagMaskCommand | kCGEventFlagMaskShift);
    id goTo = await(@"the native certificate path sheet", ^id{
        return matches(^BOOL(AXUIElementRef e) {
            return [string(attribute(e, kAXIdentifierAttribute)) isEqualToString:@"GoToWindow"];
        }, YES).firstObject;
    });
    id locator = await(@"the certificate path field in AppKit", ^id{
        return within(@[goTo], ^BOOL(AXUIElementRef e) {
            return [@[@"AXTextField", @"AXComboBox"] containsObject:role(e)];
        }, YES).firstObject;
    });
    AXUIElementRef field = (__bridge AXUIElementRef)locator;
    require(AXUIElementSetAttributeValue(field, kAXValueAttribute, (__bridge CFStringRef)path) == kAXErrorSuccess,
            @"Could not enter the disposable certificate path in the native Open panel.");
    await(@"exact certificate location", ^id{ return [string(attribute(field, kAXValueAttribute)).stringByStandardizingPath
        isEqualToString:path.stringByStandardizingPath] ? @YES : nil; });
    nap(.8); // AppKit resolves the path and selects the matching file.
    nativePanelNavigation(36, 0);
    await(@"the chosen certificate in the native browser", ^id{
        return !showingOpen() || lookup(path.lastPathComponent, nil, NO) ? @YES : nil;
    });
    if (showingOpen()) pressPickerButton(@"Open", ^BOOL{ return !showingOpen(); });
    waitName(path.lastPathComponent, nil, NO);
    inSystemPicker = NO;
    id details = waitName(@"Certificate authority details", nil, NO);
    if (![attribute((__bridge AXUIElementRef)details, kAXExpandedAttribute) boolValue]) mongoChoose(details);
    waitName(digest, nil, NO);
    press(mongoControl(@"Profile"));
}

static void protectedSessionEntry(NSArray<NSString *> *targetParts, NSString *passwordFile) {
    press(mongoControl(@"Enter password…"));
    id item = await(@"the AppKit protected password field", ^id{
        return matches(^BOOL(AXUIElementRef e) {
            return [role(e) isEqualToString:@"AXTextField"] &&
                   [string(attribute(e, kAXSubroleAttribute)) isEqualToString:@"AXSecureTextField"];
        }, YES).firstObject;
    });
    AXUIElementRef secretField = (__bridge AXUIElementRef)item;
    NSString *target = string(attribute(secretField, kAXHelpAttribute));
    for (NSString *part in targetParts)
        require([target containsString:part], @"The protected field did not describe the exact connection target.");
    id session = waitName(@"This session only", @"AXRadioButton", NO);
    press(session);
    require([attribute((__bridge AXUIElementRef)session, kAXValueAttribute) boolValue], @"Explicit session storage was not selected.");
    focus(item);
    NSString *line = [NSString stringWithContentsOfFile:passwordFile encoding:NSUTF8StringEncoding error:nil];
    require(line.length > 8 && [line hasSuffix:@"\n"], @"Missing private fixture input.");
    insertLine([line substringToIndex:line.length - 1]); // Preserve credential spaces and avoid the user's clipboard.
    press(mongoControl(@"Use for this session"));
}

static void profileSessionEntry(NSDictionary *env) {
    NSString *endpoint = [@"127.0.0.1:" stringByAppendingString:env[@"DS_MONGO_PORT"]];
    protectedSessionEntry(@[proofProfile, @"MongoDB", @"Authentication database", endpoint, env[@"DS_MONGO_USERNAME"],
        env[@"DS_MONGO_DATABASE"], env[@"DS_MONGO_AUTH_DATABASE"], env[@"DS_PROOF_CA_DIGEST"]], env[@"DS_MONGO_PASSWORD_FILE"]);
}

static void fillMongoProfile(NSDictionary *env) {
    step(@"Selecting MongoDB and entering a distinct authentication database");
    press(mongoControl(@"New connection"));
    press(mongoControl(@"MongoDB"));
    profileText(@"Profile name", @"profile-name", proofProfile);
    profileText(@"Database host", @"db-host", @"127.0.0.1");
    profileText(@"Port", @"db-port", env[@"DS_MONGO_PORT"]);
    profileText(@"Database", @"db-name", env[@"DS_MONGO_DATABASE"]);
    profileText(@"Database user", @"db-user", env[@"DS_MONGO_USERNAME"]);
    id same = waitName(@"Same as database", @"AXCheckBox", NO);
    require([attribute((__bridge AXUIElementRef)same, kAXValueAttribute) boolValue], @"Expected authentication to follow the database initially.");
    press(same);
    profileText(@"Authentication database", @"auth-db", env[@"DS_MONGO_AUTH_DATABASE"]);
    step(@"Choosing the private CA in the native Open panel and verifying its full digest");
    profilePickCA(env[@"DS_PROOF_CA_SOURCE"], env[@"DS_PROOF_CA_DIGEST"]);
}

static void openSavedMongoCatalog(NSString *database) {
    expandExplorerBranch(proofProfile);
    expandExplorerBranch(database);
    press(mongoControl(@"Collection catalog"));
}

static void exerciseMongoProfile(BOOL reopen, NSString *shot) {
    NSDictionary *env = NSProcessInfo.processInfo.environment;
    NSString *source = env[@"DS_PROOF_CA_SOURCE"];
    require([env[@"DS_MONGO_HOST"] isEqualToString:@"127.0.0.1"] && [env[@"DS_MONGO_PORT"] integerValue] > 0 &&
            [env[@"DS_MONGO_USERNAME"] isEqualToString:@"ds_find_only"] &&
            [env[@"DS_MONGO_DATABASE"] isEqualToString:@"ds_collection_proof"] &&
            [env[@"DS_MONGO_AUTH_DATABASE"] isEqualToString:@"ds_identity_proof"] &&
            [env[@"DS_PROOF_CA_DIGEST"] length] == 64 && [source.lastPathComponent isEqualToString:@"selected-fixture.pem"] &&
            [NSFileManager.defaultManager fileExistsAtPath:source] != reopen, @"Unexpected saved-profile fixture scope.");
    if (!reopen) {
        fillMongoProfile(env);
    } else {
        step(@"Opening the saved profile after restarting with the selected PEM moved");
        editSavedProfile(proofProfile);
        waitName(@"Profile revision 1", nil, NO);
        waitName(@"No credential attached", nil, NO);
        press(mongoControl(@"Test connection"));
        waitName(@"Credential required", nil, NO);
    }
    step(@"Entering a session-only password into the Cocoa secure field and testing the saved target");
    profileSessionEntry(env);
    press(mongoControl(@"Test connection"));
    waitName(@"Connection test passed", nil, NO);
    if (!reopen) {
        if (shot) screenshot(shot);
        press(mongoControl(@"Save profile"));
        waitName(@"Profile saved on this device", nil, NO);
    }
    step(@"Connecting independently and inspecting original BSON values");
    press(mongoControl(@"Connect"));
    openSavedMongoCatalog(env[@"DS_MONGO_DATABASE"]);
    mongoOpen(@"activity");
    mongoChoose(mongoDocument(1, 1));
    mongoField(@"wide", @"Int64", @"9007199254740993");
    mongoCanonical();
    editSavedProfile(proofProfile);
    press(mongoControl(@"Disconnect"));
}
