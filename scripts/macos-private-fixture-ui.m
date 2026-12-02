// Verify the mounted macOS app's selected database and its saved-profile requirement.
#define main sharedWorkbenchMain
#include "macos-sql-ui.m"
#undef main
#include "macos-saved-postgres-trust.h"

int main(int argc, const char *argv[]) {
    @autoreleasepool {
        if (argc != 3 || !AXIsProcessTrusted()) return 2;
        NSDictionary *env = NSProcessInfo.processInfo.environment;
        NSString *binary = @(argv[1]);
        @try {
            require([env[@"PGHOST"] isEqualToString:@"postgres.datastratum.test"] &&
                    [env[@"PGHOSTADDR"] isEqualToString:@"127.0.0.1"] &&
                    [env[@"PGUSER"] isEqualToString:@"ds_shell_reader"],
                    @"Use the disposable, restricted PostgreSQL fixture.");
            launch(binary, YES, NO, NO, NO, nil);
            waitName(@"Disconnected", nil, NO);
            raiseWorkbench();
            inspectSourceTrust(env, env[@"PGUSER"]);
            closeProduct(); app = NULL;

            launch(binary, NO, NO, NO, NO, nil);
            step(@"Checking the fixture entry in the connected database overview");
            press(mongoControl(@"postgres"));
            waitName(@"Private fixture", @"AXHeading", NO);
            id action = waitName(@"Create private fixture…", @"AXButton", NO);
            require(![attribute((__bridge AXUIElementRef)action, kAXEnabledAttribute) boolValue],
                    @"The environment launcher must require a saved profile for fixture keys.");
            waitName(@"Open a saved PostgreSQL connection to create a private fixture.", nil, NO);
            screenshot(@(argv[2]));
            step(@"The mounted app required a saved PostgreSQL profile for private fixtures");
        } @catch (NSException *error) {
            fprintf(stderr, "Fixture walkthrough stopped at %s: %s\n", stage.UTF8String, error.reason.UTF8String);
            closeProduct();
            return 1;
        }
        closeProduct();
        return 0;
    }
}
