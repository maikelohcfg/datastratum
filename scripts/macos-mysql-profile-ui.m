// Ordinary disconnected launch, using the native CA picker and protected password field.
static void connectMysqlProfile(BOOL reopen) {
    NSDictionary *env = NSProcessInfo.processInfo.environment;
    NSString *family = env[@"DS_PROOF_FAMILY"], *source = env[@"DS_PROOF_CA_SOURCE"];
    NSString *profile = [family stringByAppendingString:@" saved fixture"];
    NSString *user = env[@"DS_PROOF_SQL_USER"] ?: @"ds_profile_reader";
    NSString *port = env[@"DS_PROOF_PORT"], *digest = env[@"DS_PROOF_CA_DIGEST"];
    require(([@[@"MySQL", @"MariaDB"] containsObject:family]) && port.integerValue > 0
        && port.integerValue <= 65535 && digest.length == 64
        && [source.lastPathComponent isEqualToString:@"selected-fixture.pem"]
        && [NSFileManager.defaultManager fileExistsAtPath:source] != reopen, @"Expected a disposable relational profile fixture.");
    if (!reopen) {
        step(@"Creating a verified-TLS database profile");
        press(mongoControl(@"New connection"));
        press(mongoControl(family));
        profileText(@"Profile name", @"profile-name", profile);
        profileText(@"Database host", @"db-host", @"127.0.0.1");
        profileText(@"Port", @"db-port", port);
        profileText(@"Target database", @"db-name", @"datastratum_fixture");
        profileText(@"Database user", @"db-user", user);
        step(@"Importing the private CA through the native file picker");
        profilePickCA(source,digest);
    } else {
        press(mongoControl([@"Open profile " stringByAppendingString:profile]));
        waitName(@"Profile revision 1",nil,NO);
        waitName(@"No credential attached",nil,NO);
    }
    step(@"Entering the target-bound session credential");
    protectedSessionEntry(@[profile,family,[@"127.0.0.1:" stringByAppendingString:port],
        user, @"datastratum_fixture", digest],env[@"DS_PROOF_PASSWORD_FILE"]);
    step(@"Testing the temporary connection and inspecting its server observations");
    press(mongoControl(@"Test connection"));
    waitName([@"Test passed · " stringByAppendingString:family],nil,NO);
    if (!lookup(env[@"DS_PROOF_COMMENT"],nil,NO)) press(mongoControl(@"Identity details"));
    waitName(env[@"DS_PROOF_COMMENT"],nil,NO);
    waitName(env[@"DS_PROOF_VERSION"],nil,NO);
    if (!reopen) {
        press(mongoControl(@"Save profile"));
        waitName(@"Profile saved",nil,NO);
    }
    step(@"Opening a fresh saved session");
    press(mongoControl(@"Connect"));
    waitName(@"Session open",nil,NO);
    waitName([NSString stringWithFormat:@"%@ %@",family,env[@"DS_PROOF_VERSION"]],nil,NO);
    waitName(user,nil,NO);
    waitName(@"datastratum_fixture",nil,NO);
}

static void exerciseMysqlProfile(BOOL reopen, NSString *capture) {
    connectMysqlProfile(reopen);
    if (capture) screenshot(capture);
    press(mongoControl(@"Connection profile"));
    press(mongoControl(@"Disconnect"));
    waitName(@"Disconnected",nil,NO);
}
