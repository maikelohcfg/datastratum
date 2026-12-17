// Exercise the same approved native entry and CA picker used by other direct profiles.
static void exerciseKeyProfile(BOOL reopen, NSString *capture) {
    NSDictionary *env = NSProcessInfo.processInfo.environment;
    NSString *family = env[@"DS_PROOF_KEY_FAMILY"];
    NSString *profile = [family stringByAppendingString:@" saved fixture"];
    NSString *port = env[@"DS_KEY_PORT"];
    NSString *source = env[@"DS_PROOF_CA_SOURCE"];
    NSString *user = env[@"DS_KEY_USERNAME"];
    require(([@[@"Redis", @"Valkey"] containsObject:family]) && [port integerValue] > 0
        && ([@[@"ds_reader", @"ds_noinfo"] containsObject:user])
        && [env[@"DS_KEY_HOST"] isEqualToString:@"127.0.0.1"] && [env[@"DS_PROOF_CA_DIGEST"] length] == 64 &&
        [source.lastPathComponent isEqualToString:@"selected-fixture.pem"] &&
        [NSFileManager.defaultManager fileExistsAtPath:source] != reopen, @"Expected the standalone key profile fixture.");
    if (!reopen) {
        step(@"Creating a saved key profile on logical database 1");
        press(mongoControl(@"New connection"));
        press(mongoControl(family));
        profileText(@"Profile name", @"profile-name", profile);
        profileText(@"Database host", @"db-host", @"127.0.0.1");
        profileText(@"Port", @"db-port", port);
        profileText(@"ACL user", @"db-user", user);
        profileText(@"Logical database", @"db-name", @"1");
        profilePickCA(source,env[@"DS_PROOF_CA_DIGEST"]);
    } else {
        step(@"Reopening after restart and verifying that the session password expired");
        editSavedProfile(profile);
        waitName(@"Profile revision 1",nil,NO);
        waitName(@"No credential attached",nil,NO);
    }
    protectedSessionEntry(@[profile,family,[@"127.0.0.1:" stringByAppendingString:port],user,
        @"Logical database    DB 1",env[@"DS_PROOF_CA_DIGEST"]],env[@"DS_KEY_PASSWORD_FILE"]);
    press(mongoControl(@"Test connection"));
    NSString *receipt = [user isEqualToString:@"ds_noinfo"] ? @"Test passed · Configured engine only" :
        [NSString stringWithFormat:@"Test passed · %@ %@",family,env[@"DS_PROOF_KEY_VERSION"]];
    waitName(receipt,nil,NO);
    if (!reopen) {
        if (capture) screenshot(capture);
        press(mongoControl(@"Save profile"));
        waitName(@"Profile saved",nil,NO);
    }
    press(mongoControl(@"Connect"));
    expandExplorerBranch(profile);
    expandExplorerBranch(@"Database 1");
    press(mongoControl(@"Browse keys"));
    mongoMessage(@"ready to scan");
    keyList(@[],0);
    press(mongoControl(@"Start scan"));
    keyList(@[@"db-one-only, 11 bytes"],0);
    mongoChoose(waitName(@"db-one-only, 11 bytes",nil,NO));
    mongoMessage(@"6 bytes returned");
    press(mongoControl(@"Base64"));
    await(@"the exact value in the selected logical database", ^id {
        return [keyText(keyDOM(@"bytes-panel")) isEqualToString:@"aGlkZGVu"] || lookup(@"aGlkZGVu",nil,NO) ? @YES : nil;
    });
    editSavedProfile(profile);
    press(mongoControl(@"Disconnect"));
    waitName(@"Session disconnected",nil,NO);
    press(mongoControl(@"Close connection setup"));
    waitName(@"Disconnected",nil,NO);
}
