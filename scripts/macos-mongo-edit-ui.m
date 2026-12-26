// Native NSWorkspace launch and accessibility assertions for the guarded MongoDB editor.
static NSString *const originalWide = @"9007199254740993";
static NSString *const competingWide = @"9007199254740994";
static NSString *const proposedWide = @"9007199254740995";
static NSString *const unknownWide = @"9007199254740996";

static void observeEdit(NSString *phase) {
    NSString *dir = NSProcessInfo.processInfo.environment[@"DS_PROOF_EDIT_SIGNALS"];
    require([dir.lastPathComponent isEqualToString:@"gui"], @"Missing private fixture coordination directory.");
    NSString *base = [dir stringByAppendingPathComponent:phase];
    require([NSData.data writeToFile:[base stringByAppendingString:@".request"] atomically:YES],
            @"Could not notify the independent fixture reader.");
    NSDate *end = [NSDate dateWithTimeIntervalSinceNow:40];
    NSString *ack = [base stringByAppendingString:@".ok"];
    while (![NSFileManager.defaultManager fileExistsAtPath:ack] && end.timeIntervalSinceNow > 0) nap(.08);
    require([NSFileManager.defaultManager fileExistsAtPath:ack], @"The independent BSON observer did not acknowledge this phase.");
}

static void compared(NSArray<NSString *> *values) {
    id group = waitName(@"Typed value comparison", nil, NO);
    await(@"all exact Int64 values in the comparison", ^id{
        NSMutableString *label = [NSMutableString string];
        mongoText((__bridge AXUIElementRef)group, label, 0);
        for (NSString *value in values) if (![label containsString:value]) return nil;
        return @YES;
    });
}

static void selectMongoField(NSString *name) {
    NSString *label = [@"Select field " stringByAppendingString:name];
    id rowControl = waitName(label, nil, NO);
    mongoChoose(rowControl);
}

static void editWide(NSString *value, BOOL overflow) {
    selectMongoField(@"wide");
    press(mongoControl(@"Edit field…"));
    if (overflow) {
        profileText(@"New Int64 value", @"mg-new-int64", @"9223372036854775808");
        await(@"an overflowing Int64 disables Stage", ^id{
            id stageButton = lookup(@"Stage change", @"AXButton", NO);
            return stageButton && ![attribute((__bridge AXUIElementRef)stageButton,kAXEnabledAttribute) boolValue] ? @YES : nil;
        });
    }
    profileText(@"New Int64 value", @"mg-new-int64", value);
    press(mongoControl(@"Stage change"));
}

static void reviewWide(NSString *previous, NSString *proposed) {
    press(mongoControl(@"Review change"));
    waitName(@"Review field change", nil, NO);
    for (NSString *target in @[proofProfile, @"ds_collection_proof", @"ds_edit_one", @"activity", @"000000000000000000000001"])
        waitName(target, nil, NO);
    compared(@[previous, proposed]);
    mongoControl(@"Apply change");
}

static void exerciseMongoEdit(NSString *shot) {
    NSDictionary *env = NSProcessInfo.processInfo.environment;
    NSString *source = env[@"DS_PROOF_CA_SOURCE"];
    require([env[@"DS_MONGO_HOST"] isEqualToString:@"127.0.0.1"] && [env[@"DS_MONGO_PORT"] integerValue] > 0 &&
            [env[@"DS_MONGO_USERNAME"] isEqualToString:@"ds_edit_one"] && [env[@"DS_MONGO_DATABASE"] isEqualToString:@"ds_collection_proof"] &&
            [env[@"DS_MONGO_AUTH_DATABASE"] isEqualToString:@"ds_identity_proof"] && [env[@"DS_PROOF_CA_DIGEST"] length] == 64 &&
            [source.lastPathComponent isEqualToString:@"selected-fixture.pem"], @"Unexpected edit fixture scope.");
    fillMongoProfile(env);
    profileSessionEntry(env);
    press(mongoControl(@"Save profile"));
    waitName(@"Profile saved on this device", nil, NO);
    press(mongoControl(@"Connect"));
    openSavedMongoCatalog(env[@"DS_MONGO_DATABASE"]);
    mongoOpen(@"activity");
    mongoChoose(mongoDocument(1, 1));
    step(@"Selecting fields in the real BSON inspector and checking the immutable ObjectId");
    selectMongoField(@"_id");
    id immutable = waitName(@"Edit field…", @"AXButton", NO);
    require(![attribute((__bridge AXUIElementRef)immutable, kAXEnabledAttribute) boolValue], @"The immutable ObjectId allowed editing.");
    step(@"Staging a wide Int64 and reviewing the exact change without modifying the database");
    editWide(proposedWide, YES);
    mongoCanonical();
    reviewWide(originalWide, proposedWide);
    if (shot) screenshot(shot);
    observeEdit(@"first-review");
    press(mongoControl(@"Apply change"));
    waitName(@"Field changed", nil, NO);
    compared(@[originalWide, competingWide, proposedWide]);
    observeEdit(@"conflict");
    step(@"Rebasing the conflict, preserving a concurrent sibling, and reloading the acknowledged update");
    press(mongoControl(@"Reload and edit"));
    id field = waitName(@"New Int64 value", @"AXTextField", NO);
    require([string(attribute((__bridge AXUIElementRef)field,kAXValueAttribute)) isEqualToString:proposedWide],
            @"The proposed Int64 changed during the fresh conflict read.");
    press(mongoControl(@"Stage change"));
    reviewWide(competingWide, proposedWide);
    observeEdit(@"rebased-review");
    press(mongoControl(@"Apply change"));
    waitName(@"Change applied", nil, NO);
    observeEdit(@"applied");
    press(mongoControl(@"Reload document"));
    step(@"Independently verifying a committed update that received a write-concern error");
    editWide(unknownWide, NO);
    reviewWide(proposedWide, unknownWide);
    observeEdit(@"uncertain-review");
    press(mongoControl(@"Apply change"));
    waitName(@"Write outcome unknown", nil, NO);
    mongoMessage(@"could not confirm the write concern (code 64)");
    require(!lookup(@"Apply change", @"AXButton", NO), @"The same uncertain attempt offered another Apply.");
    observeEdit(@"unknown");
    press(mongoControl(@"Verify on fresh session"));
    mongoControl(@"Start fresh read");
    mongoMessage(@"the field matched the staged value on read-only session");
    observeEdit(@"verified");
    press(mongoControl(@"Start fresh read"));
    step(@"Submitting one reviewed change after the writer's update grant was revoked");
    editWide(@"9007199254740997", NO);
    reviewWide(unknownWide, @"9007199254740997");
    observeEdit(@"deny-review");
    press(mongoControl(@"Apply change"));
    waitName(@"Update permission denied", nil, NO);
    mongoMessage(@"server code 13");
    observeEdit(@"denied");
    press(mongoControl(@"Reopen collection"));
    waitName(@"Reopen collection?", nil, NO);
    id owner = waitName(@"Keep editing", @"AXButton", NO), continueButton = nil;
    for (NSUInteger depth = 0; owner && depth < 7 && !continueButton; depth++) {
        owner = attribute((__bridge AXUIElementRef)owner,kAXParentAttribute);
        if (!owner || [role((__bridge AXUIElementRef)owner) isEqualToString:@"AXWebArea"]) break;
        continueButton = within(@[owner], ^BOOL(AXUIElementRef e) {
            return [role(e) isEqualToString:@"AXButton"] && named(e, @"Reopen collection", NO);
        }, YES).firstObject;
    }
    require(continueButton != nil, @"The denied review did not offer an explicit fresh-read confirmation.");
    press(continueButton);
    selectMongoField(@"wide");
    mongoMessage(@"the current account is read only for this collection");
    require(![attribute((__bridge AXUIElementRef)waitName(@"Edit field…", @"AXButton", NO),kAXEnabledAttribute) boolValue],
            @"The acknowledged denial permitted another edit in the same collection session.");
}
