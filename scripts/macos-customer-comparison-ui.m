// Exercise both PostgreSQL entry paths without adding a fixture trust root to macOS.
#define main sharedWorkbenchMain
#include "macos-sql-ui.m"
#undef main

static void saveTarget(NSDictionary *env) {
    NSString *port = env[@"DS_COMPARE_MYSQL_PORT"];
    waitName(@"Disconnected", nil, NO);
    raiseWorkbench();
    step(@"Opening the saved MySQL connection form");
    press(mongoControl(@"New connection"));
    waitName(@"Select a database engine.", nil, NO);
    press(mongoControl(@"MySQL"));
    profileText(@"Profile name", @"profile-name", @"Reporting");
    profileText(@"Database host", @"db-host", @"127.0.0.1");
    profileText(@"Port", @"db-port", port);
    profileText(@"Target database", @"db-name", @"datastratum_fixture");
    profileText(@"Database user", @"db-user", @"ds_compare");
    profilePickCA(env[@"DS_PROOF_CA_SOURCE"], env[@"DS_PROOF_CA_DIGEST"]);
    protectedSessionEntry(@[@"Reporting", @"MySQL", [@"127.0.0.1:" stringByAppendingString:port],
                           @"ds_compare", @"datastratum_fixture", env[@"DS_PROOF_CA_DIGEST"]],
                          env[@"DS_PROOF_PASSWORD_FILE"]);
    waitName(@"Credential ready for this draft", nil, NO);
    step(@"Testing the saved MySQL target");
    press(mongoControl(@"Test connection"));
    waitName(@"Test passed · MySQL", nil, NO);
    press(mongoControl(@"Save profile"));
    waitName(@"Profile saved", nil, NO);
    press(mongoControl(@"Close connection setup"));
    step(@"Verified saved MySQL role with its private CA");
}

static void inspectSourceTrust(NSDictionary *env) {
    NSString *port = env[@"PGPORT"];
    press(mongoControl(@"New connection"));
    press(mongoControl(@"PostgreSQL"));
    profileText(@"Profile name", @"profile-name", @"Development");
    profileText(@"Database host", @"db-host", @"localhost");
    profileText(@"Port", @"db-port", port);
    profileText(@"Database", @"db-name", @"postgres");
    profileText(@"Database user", @"db-user", @"ds_reader");
    protectedSessionEntry(@[@"Development", @"PostgreSQL", [@"localhost:" stringByAppendingString:port],
                           @"ds_reader", @"postgres"], env[@"DS_PROOF_PASSWORD_FILE"]);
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

int main(int argc, const char *argv[]) {
    @autoreleasepool {
        if (argc!=3 || !AXIsProcessTrusted()) return 2;
        NSDictionary *env = NSProcessInfo.processInfo.environment;
        NSString *binary = @(argv[1]);
        @try {
            require([[env[@"DS_PROOF_CA_SOURCE"] lastPathComponent] isEqualToString:@"selected-fixture.pem"] &&
                    [env[@"PGHOST"] isEqualToString:@"postgres.datastratum.test"] &&
                    [env[@"PGHOSTADDR"] isEqualToString:@"127.0.0.1"], @"Use the isolated customer comparison fixture.");
            launch(binary, YES, NO, NO, NO, nil);
            saveTarget(env);
            inspectSourceTrust(env);
            closeProduct(); app=NULL;
            launch(binary, NO, NO, NO, NO, nil);
            press(mongoControl(@"customers"));
            press(mongoControl(@"Compare with MySQL…"));
            waitName(@"Customer data comparison", nil, NO);
            waitName(@"Comparison unavailable", nil, NO);
            mongoMessage(@"saved postgresql connection");
            screenshot(@(argv[2]));
            step(@"Mounted Table Data opened comparison and required a saved source");
        } @catch (NSException *error) {
            fprintf(stderr, "Comparison stopped at %s: %s\n",stage.UTF8String,error.reason.UTF8String);
            if (app && !inSystemPicker) {
                matches(^BOOL(AXUIElementRef el) {
                    if ([role(el) isEqualToString:@"AXHeading"]) {
                        NSString *label = [names(el) componentsJoinedByString:@" "];
                        fprintf(stderr, "  heading %.120s\n", label.UTF8String);
                    }
                    return NO;
                }, NO);
            }
            closeProduct();
            return 1;
        }
        closeProduct();
        return 0;
    }
}
