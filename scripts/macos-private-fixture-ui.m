// Verify the mounted macOS app's selected database and its saved-profile requirement.
#define main sharedWorkbenchMain
#include "macos-sql-ui.m"
#undef main
#include "macos-saved-postgres-trust.h"

int main(int argc, const char *argv[]) {
    @autoreleasepool {
        BOOL aiContext = argc == 4 && [@(argv[3]) isEqualToString:@"--ai-context"];
        if ((argc != 3 && !aiContext) || !AXIsProcessTrusted()) return 2;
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
            NSString *actionName;
            if (aiContext) {
                step(@"Checking the contextual assistant entry on the selected table");
                press(waitName(@"orders", @"AXButton", NO));
                actionName = @"Configure one turn";
            } else {
                step(@"Checking the fixture entry in the connected database overview");
                expandExplorerBranch(@"Database tools");
                press(mongoControl(@"Database overview"));
                waitName(@"Private fixture", @"AXHeading", NO);
                actionName = @"Create private fixture…";
                waitName(@"Open a saved PostgreSQL connection to create a private fixture.", nil, NO);
            }
            id action = waitName(actionName, @"AXButton", NO);
            require(![attribute((__bridge AXUIElementRef)action, kAXEnabledAttribute) boolValue],
                    @"The feature must require a saved PostgreSQL profile.");
            screenshot(@(argv[2]));
            step(@"The mounted app required a saved PostgreSQL profile for the selected feature");
        } @catch (NSException *error) {
            fprintf(stderr, "Fixture walkthrough stopped at %s: %s\n", stage.UTF8String, error.reason.UTF8String);
            closeProduct();
            return 1;
        }
        closeProduct();
        return 0;
    }
}
