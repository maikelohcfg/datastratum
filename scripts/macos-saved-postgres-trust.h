// Check the saved PostgreSQL TLS path using a temporary profile and a session-only credential.
static void inspectSourceTrust(NSDictionary *env, NSString *login) {
    NSString *port = env[@"PGPORT"];
    step(@"Opening saved PostgreSQL profile");
    press(mongoControl(@"New connection"));
    waitName(@"Choose the software your server uses or open a file.", nil, NO);
    press(mongoControl(@"PostgreSQL"));
    profileText(@"Profile name", @"profile-name", @"Development");
    profileText(@"Database host", @"db-host", @"localhost");
    profileText(@"Port", @"db-port", port);
    profileText(@"Database", @"db-name", @"postgres");
    profileText(@"Database user", @"db-user", login);
    protectedSessionEntry(@[@"Development", @"PostgreSQL", [@"localhost:" stringByAppendingString:port],
                           login, @"postgres"], env[@"DS_PROOF_PASSWORD_FILE"]);
    waitName(@"Credential ready for this target", nil, NO);
    step(@"Connecting the saved PostgreSQL source");
    press(mongoControl(@"Save profile"));
    waitName(@"Profile saved on this device", nil, NO);
    press(mongoControl(@"Connect"));
    waitName(@"Connect could not complete", nil, NO);
    press(mongoControl(@"Test connection"));
    // The native driver may map the failed verified handshake to either diagnostic.
    NSString *denial = await(@"rejection of untrusted PostgreSQL certificate", ^id {
        if (lookup(@"Database TLS verification failed", nil, NO)) return @"Database TLS verification failed";
        if (lookup(@"The TLS handshake failed. Verify the database hostname and trusted certificate authorities.", nil, NO))
            return @"The TLS handshake failed.";
        if (lookup(@"A verified database session could not be opened. Check the endpoint, authentication and route.", nil, NO))
            return @"A verified database session could not be opened.";
        return nil;
    });
    step(denial);
}
