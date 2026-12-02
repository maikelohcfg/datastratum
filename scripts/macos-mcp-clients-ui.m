// Launch the packaged workbench and confirm a stock client's live STDIO session.
#define main sharedWorkbenchMain
#include "macos-sql-ui.m"
#undef main

int main(int argc, const char *argv[]) {
    @autoreleasepool {
        if (argc != 3 || !AXIsProcessTrusted()) return 2;
        @try {
            launch(@(argv[1]), YES, NO, NO, NO, nil);
            waitName(@"Disconnected", nil, NO);
            press(waitName(@"External clients", @"AXButton", NO));
            waitName(@"Copy configuration", @"AXButton", NO);
            NSString *config = await(@"Rendered installed bridge configuration", ^id {
                for (id node in matches(^BOOL(AXUIElementRef e){return [role(e) isEqualToString:@"AXStaticText"];}, NO)) {
                    for (NSString *s in names((__bridge AXUIElementRef)node)) {
                        if ([s containsString:@"mcpServers"] && [s containsString:@"--state-dir"]) return s;
                    }
                }
                return nil;
            });
            id obj = [NSJSONSerialization JSONObjectWithData:[config dataUsingEncoding:NSUTF8StringEncoding] options:0 error:NULL];
            require(obj != nil, @"The mounted bridge configuration was unreadable.");
            NSData *line = [NSJSONSerialization dataWithJSONObject:obj options:0 error:NULL];
            fwrite(line.bytes,1,line.length,stdout); puts(""); fflush(stdout);
            char challenge[16] = {};
            require(fgets(challenge,sizeof(challenge),stdin)!=NULL, @"Fixture client ended.");
            NSString *code = [@(challenge) stringByTrimmingCharactersInSet:NSCharacterSet.whitespaceAndNewlineCharacterSet];
            require(code.length==6, @"Missing local code.");
            id pending = await(@"Pending request", ^id {
                return matches(^BOOL(AXUIElementRef e) {
                    if (![role(e) isEqualToString:@"AXButton"]) return NO;
                    for (NSString *s in names(e)) if ([s containsString:@"Confirm pairing code"]) return YES;
                    return NO;
                }, YES).firstObject;
            });
            press(pending);
            focus(waitName(@"One-time code", @"AXTextField", YES));
            insertLine(code);
            press(waitName(@"Confirm pairing", @"AXButton", NO));
            waitName(@"Review metadata grant", @"AXButton", NO);
            screenshot(@(argv[2]));
            puts("paired"); fflush(stdout);
            require(fgets(challenge,sizeof(challenge),stdin)!=NULL, @"Missing fixture revocation request.");
            press(waitName(@"Revoke client access…", @"AXButton", NO));
            press(waitName(@"Revoke access", @"AXButton", NO));
            waitName(@"Client access revoked", nil, NO);
            puts("revoked"); fflush(stdout);
            require(fgets(challenge,sizeof(challenge),stdin)!=NULL, @"Missing fixture completion.");
            closeProduct();
        } @catch(NSException *e) {
            fprintf(stderr,"Mounted MCP acceptance: %s\n",e.reason.UTF8String);
            closeProduct(); return 1;
        }
    }
    return 0;
}
