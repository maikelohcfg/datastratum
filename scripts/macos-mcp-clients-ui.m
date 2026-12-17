// Launch the packaged workbench and confirm a stock client's live STDIO session.
#define SQLITE_FILE_UI_ENTRY sharedSqliteFileMain
#include "macos-sqlite-file-ui.m"
#undef SQLITE_FILE_UI_ENTRY
#include <errno.h>
#include <limits.h>
#include <sys/stat.h>

static NSString *const sqliteFixtureName = @"assistant-scope.sqlite3";
static NSString *const codexLabel = @"codex-mcp-client";
static NSString *const sharedObject = @"main.shared_fixture";
static NSString *const withheldObject = @"main.withheld_fixture";
static NSString *const serverProfile = @"Mac MariaDB grant fixture";
static NSString *const secondServerProfile = @"Mac MariaDB second grant fixture";
static NSString *const administratorProfile = @"Mac MariaDB administrator fixture";
static NSString *const serverAlpha = @"explorer_alpha";
static NSString *const serverBeta = @"explorer_beta";

static NSString *fixtureLine(void) {
    char input[32] = {};
    require(fgets(input, sizeof(input), stdin) != NULL, @"The fixture process ended before its next step.");
    return [@(input) stringByTrimmingCharactersInSet:NSCharacterSet.whitespaceAndNewlineCharacterSet];
}

static void sendStep(const char *value) {
    puts(value);
    fflush(stdout);
}

static BOOL ownedFixturePath(NSString *path, mode_t type, mode_t permissions) {
    const char *supplied = path.fileSystemRepresentation;
    char canonical[PATH_MAX];
    struct stat info;
    // Foundation may rewrite /private/tmp as /tmp even when no component
    // is a symlink. Verify the actual filesystem spelling given to Rust.
    return supplied && realpath(supplied, canonical) && !strcmp(supplied, canonical) &&
        lstat(supplied, &info) == 0 && (info.st_mode & S_IFMT) == type &&
        (info.st_mode & 0777) == permissions && info.st_uid == geteuid() &&
        (type != S_IFREG || info.st_nlink == 1);
}

static NSString *codexFixtureHome(NSString *expected, NSDictionary<NSString *, NSString *> *env) {
    NSString *state = env[@"DATASTRATUM_STATE_DIR"];
    NSString *root = state.stringByDeletingLastPathComponent;
    NSString *client = [root stringByAppendingPathComponent:@"client"];
    NSString *file = [client stringByAppendingPathComponent:@"config.toml"];
    require([state.lastPathComponent isEqualToString:@"state"] &&
            [root.stringByDeletingLastPathComponent isEqualToString:@"/private/tmp"] &&
            [root.lastPathComponent hasPrefix:@"ds-mcp-ui-"] &&
            [state isEqualToString:[root stringByAppendingPathComponent:@"state"]] &&
            [file isEqualToString:expected] && ownedFixturePath(root, S_IFDIR, 0700) &&
            ownedFixturePath(client, S_IFDIR, 0700) && ownedFixturePath(file, S_IFREG, 0600),
            @"A verified configuration path inside the dedicated temporary Codex fixture is required.");
    return client;
}

static void chooseSetup(void) {
    press(waitName(@"Connect assistant", @"AXButton", NO));
    waitName(@"Choose assistant", nil, NO);
}

static void chooseAssistant(NSString *label) {
    press(await(label, ^id {
        return matches(^BOOL(AXUIElementRef e) {
            return [@[@"AXButton", @"AXCheckBox", @"AXToggleButton", @"AXRadioButton"] containsObject:role(e)] &&
                named(e, label, NO) && [attribute(e, kAXEnabledAttribute) boolValue];
        }, YES).firstObject;
    }));
}

static void changeCodexFixture(NSString *file, BOOL remove) {
    chooseAssistant(@"Codex");
    press(waitName(remove ? @"Preview removal" : @"Preview install", @"AXButton", NO));
    NSString *title = remove ? @"Remove configuration" : @"Install configuration";
    id action = await(@"a configuration preview for the exact temporary fixture path", ^id {
        if (!ownedFixturePath(file, S_IFREG, 0600) || !lookup(file, nil, NO)) return nil;
        id control = lookup(title, @"AXButton", NO);
        return [attribute((__bridge AXUIElementRef)control, kAXEnabledAttribute) boolValue] ? control : nil;
    });
    press(action);
    waitName(remove ? @"The local DataStratum entry was removed." : @"The local DataStratum entry was installed.", nil, YES);
}

static void sendManualConfiguration(void) {
    chooseAssistant(@"Other MCP client");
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
    fwrite(line.bytes, 1, line.length, stdout);
    sendStep("");
}

static void verifySqliteFixture(NSString *file, NSString *root, NSString *state) {
    struct stat info;
    require([file isEqualToString:[root stringByAppendingPathComponent:sqliteFixtureName]] &&
            ownedFixturePath(file, S_IFREG, 0400) &&
            lstat(state.fileSystemRepresentation, &info) == -1 && errno == ENOENT,
            @"Expected a read-only SQLite fixture next to a fresh private state directory.");
}

static void openSqliteFixture(NSString *file, NSString *root) {
    waitName(@"Disconnected", nil, NO);
    press(mongoControl(@"New connection"));
    press(mongoControl(@"SQLite"));
    waitName(@"Open database file", nil, NO);
    chooseFixture(@"Choose file…", file, @"open", root);
    id readOnly = waitName(@"Read only", @"AXRadioButton", NO);
    require(ownedFixturePath(file, S_IFREG, 0400) &&
            [attribute((__bridge AXUIElementRef)readOnly, kAXValueAttribute) boolValue] &&
            lookup(file, nil, NO), @"Confirm the exact fixture path and read-only mode before opening.");
    press(enabledButton(@"Open database"));
    id receipt = waitName(@"SQLite connection receipt", nil, NO);
    for (NSString *value in @[file, @"Read only", @"Session open"]) {
        await(value, ^id {
            return within(@[receipt], ^BOOL(AXUIElementRef e) { return named(e, value, NO); }, YES).firstObject;
        });
    }
}

static void chooseExactPopupAt(NSString *label, NSString *value, NSUInteger index) {
    builderChoice(label, index, value);
    require([string(attribute((__bridge AXUIElementRef)builderPopup(label), kAXValueAttribute)) isEqualToString:value],
            [NSString stringWithFormat:@"The selected %@ must exactly match the fixture.", label]);
}

static void chooseExactPopup(NSString *label, NSString *value) {
    chooseExactPopupAt(label, value, 1);
}

static BOOL disposablePort(NSString *port) {
    return port.length >= 4 && port.length <= 5 &&
        [port rangeOfCharacterFromSet:[NSCharacterSet characterSetWithCharactersInString:@"0123456789"].invertedSet].location == NSNotFound &&
        port.integerValue > 1024 && port.integerValue <= 65535;
}

static BOOL freshFixtureState(NSString *state) {
    struct stat info;
    return lstat(state.fileSystemRepresentation, &info) == -1 && errno == ENOENT;
}

static NSArray<NSString *> *verifyServerFixtures(NSDictionary<NSString *, NSString *> *env, NSString *state) {
    NSString *first = env[@"DS_MCP_SERVER_PORT"], *second = env[@"DS_MCP_SECOND_SERVER_PORT"];
    require(first && second && first.integerValue != second.integerValue &&
            freshFixtureState(state),
            @"Expected distinct disposable MariaDB ports and a fresh private state directory.");
    NSArray *ports = @[first, second];
    for (NSString *port in ports) {
        require(disposablePort(port), @"Expected a disposable loopback MariaDB port.");
    }
    return ports;
}

static NSString *verifyAdministratorFixture(NSDictionary<NSString *, NSString *> *env, NSString *root, NSString *state) {
    NSString *passwordFile = [root stringByAppendingPathComponent:@"administrator-password"];
    require(disposablePort(env[@"DS_MCP_SERVER_PORT"]) && freshFixtureState(state) &&
            [env[@"DS_MCP_ADMIN_PASSWORD_FILE"] isEqualToString:passwordFile] && ownedFixturePath(passwordFile, S_IFREG, 0600),
            @"Expected a fresh private state directory, one disposable MariaDB port and its private fixture credential.");
    return passwordFile;
}

static void saveServerFixture(NSString *profile, NSString *port, NSString *passwordFile) {
    step(@"Saving the isolated loopback MariaDB profile");
    waitName(@"Disconnected", nil, NO);
    press(mongoControl(@"New connection"));
    press(mongoControl(@"MariaDB"));
    profileText(@"Profile name", @"profile-name", profile);
    profileText(@"Database host", @"db-host", @"127.0.0.1");
    profileText(@"Port", @"db-port", port);
    profileText(@"Target database", @"db-name", serverAlpha);
    profileText(@"Database user", @"db-user", passwordFile ? @"root" : @"explorer_reader");
    chooseExactPopupAt(@"Authentication", passwordFile ? @"Password" : @"Connect without a password", passwordFile ? 0 : 1);
    chooseExactPopup(@"Database transport", @"Plain text");
    NSString *endpoint = [@"127.0.0.1:" stringByAppendingString:port];
    waitName(endpoint, nil, NO);
    if (passwordFile) {
        require(ownedFixturePath(passwordFile, S_IFREG, 0600), @"The verified fixture credential is unavailable.");
        protectedSessionEntry(@[profile, @"MariaDB", @"Database user    root", @"Target database    explorer_alpha", endpoint], passwordFile);
        waitName(@"Credential ready for this draft", nil, NO);
    } else {
        require(!lookup(@"Open native entry", nil, NO), @"This disposable profile must use the fixture account without a password.");
    }
    press(enabledButton(@"Test connection"));
    waitName(@"Test passed · MariaDB", nil, NO);
    press(enabledButton(@"Save profile"));
    waitName(@"Profile saved", nil, NO);
    if (passwordFile) waitName(@"Session credential attached", nil, NO);
    press(enabledButton(@"Close connection setup"));
    waitName(@"Disconnected", nil, NO);
}

static id withinName(id parent, NSString *label, NSString *kind, BOOL prefix) {
    return await(label, ^id {
        return within(@[parent], ^BOOL(AXUIElementRef element) {
            return (!kind || [role(element) isEqualToString:kind]) && named(element, label, prefix);
        }, YES).firstObject;
    });
}

static id reviewDisclosure(id review, NSString *label, BOOL prefix) {
    return await(label, ^id {
        return within(@[review], ^BOOL(AXUIElementRef e) {
            return [@[@"AXDisclosureTriangle", @"AXButton"] containsObject:role(e)] && named(e, label, prefix);
        }, YES).firstObject;
    });
}

static void confirmReviewedAccess(id review, NSString *title) {
    press(await(@"the enabled authorization button in the fixture review", ^id {
        return within(@[review], ^BOOL(AXUIElementRef e) {
            return [role(e) isEqualToString:@"AXButton"] && named(e, title, NO) &&
                [attribute(e, kAXEnabledAttribute) boolValue];
        }, YES).firstObject;
    }));
}

static void chooseServerProfile(NSString *profile, NSUInteger preferredIndex) {
    NSString *engine = @" · MariaDB";
    NSString *expected = [profile stringByAppendingString:engine];
    @try {
        chooseExactPopupAt(@"Connection", expected, preferredIndex);
    } @catch (NSException *failure) {
        // Native profile ordering is by UUID. A keyboard fallback may select the
        // other isolated profile first if WebKit did not expose its menu items.
        NSString *other = [profile isEqualToString:serverProfile] ? secondServerProfile : serverProfile;
        NSString *actual = string(attribute((__bridge AXUIElementRef)builderPopup(@"Connection"), kAXValueAttribute));
        if (![actual isEqualToString:[other stringByAppendingString:engine]]) @throw failure;
        chooseExactPopupAt(@"Connection", expected, 3 - preferredIndex);
    }
}

static void grantServerFixture(NSString *profile, NSUInteger menuIndex) {
    step(@"Reviewing the MariaDB set for the isolated Codex client");
    waitName(@"Server to share", @"AXGroup", NO);
    chooseServerProfile(profile, menuIndex);
    id selection = waitName(@"Databases to share", @"AXGroup", NO);
    id current = withinName(selection, @"All current user databases", @"AXRadioButton", NO);
    press(current);
    require([attribute((__bridge AXUIElementRef)current, kAXValueAttribute) boolValue],
            @"The fixture may share only the reviewed current databases.");
    withinName(selection, @"2 selected · 2 shown", nil, YES);
    id explore = withinName(selection, @"Explore", @"AXRadioButton", NO);
    require([attribute((__bridge AXUIElementRef)explore, kAXValueAttribute) boolValue] &&
            [string(attribute((__bridge AXUIElementRef)builderPopup(@"Default access · Schema and statistics"), kAXValueAttribute)) isEqualToString:@"Allow"],
            @"Only schema access may be granted to the MariaDB fixture.");
    press(enabledButton(@"Review access"));
    id review = waitName(@"Review database access", @"AXGroup", NO);
    withinName(review, [@"Sharing with " stringByAppendingString:codexLabel], nil, YES);
    withinName(review, [profile stringByAppendingString:@" · MariaDB"], @"AXHeading", NO);
    withinName(review, @"All current user databases · 2 databases · 0 overrides", nil, NO);
    withinName(review, serverAlpha, @"AXHeading", NO);
    withinName(review, serverBeta, @"AXHeading", NO);
    withinName(review, @"Default access · Schema and statistics", nil, NO);
    confirmReviewedAccess(review, @"Grant access");
    id receipt = waitName(@"Access granted", @"AXGroup", NO);
    withinName(receipt, @"All current user databases · 2 databases · 0 overrides", nil, NO);
}

static void revokeServerFixture(NSString *profile) {
    NSString *setName = [@"Database set · " stringByAppendingString:profile];
    id set = waitName(setName, @"AXGroup", NO);
    press(withinName(set, @"Revoke database set…", @"AXButton", NO));
    id revoke = waitName(@"Revoke database set?", @"AXGroup", NO);
    withinName(revoke, [NSString stringWithFormat:@"%@ · %@", codexLabel, profile], nil, NO);
    press(withinName(revoke, @"Revoke database set", @"AXButton", NO));
    waitName([NSString stringWithFormat:@"Revoked the database set on %@.", profile], nil, YES);
    await(@"the exact fixture set to disappear", ^id { return lookup(setName, @"AXGroup", NO) ? nil : @YES; });
}

static void selectServerGrant(NSString *capture) {
    require([fixtureLine() isEqualToString:@"share"], @"Missing fixture share request.");
    press(enabledButton(@"Choose database access"));
    press(waitName(@"Multiple databases", @"AXRadioButton", NO));
    grantServerFixture(serverProfile, 1);
    sendStep("server-granted");

    require([fixtureLine() isEqualToString:@"share-second"], @"Missing second fixture share request.");
    press(enabledButton(@"Add another connection"));
    grantServerFixture(secondServerProfile, 2);
    screenshot(capture);
    sendStep("second-server-granted");

    require([fixtureLine() isEqualToString:@"revoke-set"], @"Missing fixture set revocation request.");
    press(enabledButton(@"Back to client"));
    revokeServerFixture(serverProfile);
    waitName([@"Database set · " stringByAppendingString:secondServerProfile], @"AXGroup", NO);
    sendStep("server-set-revoked");

    require([fixtureLine() isEqualToString:@"revoke-second"], @"Missing second fixture set revocation request.");
    revokeServerFixture(secondServerProfile);
    sendStep("second-set-revoked");
}

static BOOL reviewObject(AXUIElementRef element, NSString *object) {
    return named(element, object, NO) ||
        named(element, [object stringByAppendingString:@"table"], NO) ||
        named(element, [object stringByAppendingString:@" table"], NO);
}

static void requireReviewTarget(NSString *dialog, NSString *targetText) {
    id review = waitName(dialog, @"AXGroup", NO);
    await(@"the exact fixture target in the revoke dialog", ^id {
        return within(@[review], ^BOOL(AXUIElementRef element) {
            return [role(element) isEqualToString:@"AXStaticText"] && named(element, targetText, YES);
        }, YES).firstObject;
    });
}

// WebKit can split inline text at the boundary between a React value and
// adjacent literal text. Check the full sentence in the scoped review.
static void reviewText(id review, NSString *expected) {
    await(expected, ^id {
        NSMutableString *contents = [NSMutableString string];
        within(@[review], ^BOOL(AXUIElementRef e) {
            if ([role(e) isEqualToString:@"AXStaticText"]) {
                [contents appendString:string(attribute(e, kAXValueAttribute))];
            }
            return NO;
        }, NO);
        return [contents containsString:expected] ? @YES : nil;
    });
}

static void editAdministratorDuration(NSString *target, NSString *previous, NSString *duration, NSUInteger option) {
    waitName(target, @"AXHeading", NO);
    press(enabledButton(@"Change duration…"));
    id picker = await(@"the administrator duration picker", ^id { return builderPopup(@"Access duration"); });
    require([string(attribute((__bridge AXUIElementRef)picker, kAXValueAttribute)) isEqualToString:previous],
            @"The administrator grant did not show the expected current duration.");
    chooseExactPopupAt(@"Access duration", duration, option);
    press(enabledButton(@"Save duration"));
    waitName(@"Duration saved.", nil, NO);
    waitName(target, @"AXHeading", NO);
}

static void selectAdministratorGrant(NSString *capture) {
    require([fixtureLine() isEqualToString:@"share"], @"Missing administrator fixture share request.");
    press(enabledButton(@"Choose database access"));
    id one = waitName(@"One database", @"AXRadioButton", NO);
    require([attribute((__bridge AXUIElementRef)one, kAXValueAttribute) boolValue], @"Only one reviewed database may be shared.");
    chooseExactPopup(@"Connection", [administratorProfile stringByAppendingString:@" · MariaDB"]);
    chooseExactPopup(@"Database", serverAlpha);
    chooseExactPopupAt(@"Access preset · Run read-only SQL", @"Allow", 2);
    press(enabledButton(@"Review access"));
    id review = waitName(@"Review database access", @"AXGroup", NO);
    withinName(review, codexLabel, nil, YES);
    id details = reviewDisclosure(review, @"Permission details", NO);
    press(details);
    withinName(review, administratorProfile, nil, NO);
    withinName(review, serverAlpha, nil, NO);
    press(details);
    reviewText(review, @"Administrator login · Restricted SQL");
    reviewText(review, @"DataStratum limits this login to SELECT on ordinary application tables in the reviewed database.");
    chooseExactPopupAt(@"Read-only SQL", @"Allow", 0);
    chooseExactPopupAt(@"SQL results", @"Share automatically", 1);
    reviewText(review, @"The client receives bounded SQL results automatically");
    chooseExactPopupAt(@"Access duration", @"No time limit for this session", 3);
    reviewText(review, @"Ends on assistant or database disconnect, or revocation.");
    reviewText(review, @"Per query · 50 rows · 16 KiB · 10 seconds");
    screenshot(capture);
    confirmReviewedAccess(review, @"Grant access as root@%");
    id receipt = waitName(@"Access granted", @"AXGroup", NO);
    withinName(receipt, @"No time limit for this session", nil, NO);
    press(withinName(receipt, @"Back to client", @"AXButton", NO));
    NSString *target = [NSString stringWithFormat:@"%@ / %@", administratorProfile, serverAlpha];
    waitName(target, @"AXHeading", NO);
    sendStep("administrator-granted");

    require([fixtureLine() isEqualToString:@"duration-eight-hours"], @"Missing administrator fixture duration extension request.");
    editAdministratorDuration(target, @"No time limit for this session", @"8 hours", 2);
    sendStep("administrator-eight-hours");

    require([fixtureLine() isEqualToString:@"duration-session"], @"Missing administrator fixture session duration request.");
    editAdministratorDuration(target, @"8 hours", @"No time limit for this session", 3);
    sendStep("administrator-session-duration");

    require([fixtureLine() isEqualToString:@"revoke-grant"], @"Missing administrator fixture revocation request.");
    press(enabledButton(@"Revoke database access…"));
    requireReviewTarget(@"Revoke database access?", [NSString stringWithFormat:@"End this grant for %@ / %@.", codexLabel, target]);
    press(enabledButton(@"Revoke database access"));
    waitName(@"Database access revoked.", nil, NO);
    await(@"the isolated administrator grant to disappear", ^id { return lookup(target, @"AXHeading", NO) ? nil : @YES; });
    sendStep("administrator-grant-revoked");
}

static void verifySqlitePreflight(NSString *command, NSString *operation, NSString *action) {
    require([fixtureLine() isEqualToString:command], @"Missing the isolated SQLite preflight step.");
    id inbox = waitName(@"Approvals inbox", @"AXGroup", NO);
    id pending = withinName(inbox, @"Review", @"AXButton", NO);
    require(within(@[inbox], ^BOOL(AXUIElementRef element) {
        return [role(element) isEqualToString:@"AXButton"] && named(element, @"Review", NO);
    }, NO).count == 1, @"The isolated inbox must have one pending read.");
    press(pending);
    id dialog = waitName(@"Review assistant request", @"AXGroup", NO);
    withinName(dialog, [NSString stringWithFormat:@"%@ · %@", operation, codexLabel], nil, NO);
    withinName(dialog, sqliteFixtureName, nil, NO);
    withinName(dialog, @"main", nil, NO);
    withinName(dialog, @"Requested action", @"AXHeading", NO);
    press(withinName(dialog, action, @"AXButton", NO));
    await(@"the completed preflight dialog to close", ^id {
        return lookup(@"Review assistant request", @"AXGroup", NO) ? nil : @YES;
    });
    sendStep("preflight-decided");
}

static void manageIsolatedCodex(void) {
    id roster = waitName(@"Client registrations", @"AXGroup", NO);
    press(await(@"the isolated stock Codex registration", ^id {
        return within(@[roster], ^BOOL(AXUIElementRef element) {
            if (![role(element) isEqualToString:@"AXButton"]) return NO;
            for (NSString *label in names(element)) {
                if ([label hasPrefix:codexLabel] && [label hasSuffix:@"Manage"]) return YES;
            }
            return NO;
        }, YES).firstObject;
    }));
}

static void selectSqliteGrant(NSString *capture) {
    require([fixtureLine() isEqualToString:@"share"], @"Missing fixture share request.");
    press(enabledButton(@"Choose database access"));
    waitName(@"Share database access", nil, NO);
    chooseExactPopup(@"Connection", [sqliteFixtureName stringByAppendingString:@" · SQLite"]);
    chooseExactPopup(@"Database", @"main");
    waitName(@"Choose access", nil, NO);
    waitName(sqliteFixtureName, nil, NO);
    waitName(@"read-only main file", nil, NO);
    id schema = waitName(@"Explore", @"AXRadioButton", NO);
    require([attribute((__bridge AXUIElementRef)schema, kAXValueAttribute) boolValue],
            @"The schema-only preset must be selected.");
    chooseExactPopup(@"Access preset · Schema and statistics", @"Ask first");
    id selected = waitName(sharedObject, @"AXCheckBox", YES);
    id withheld = waitName(withheldObject, @"AXCheckBox", YES);
    require(![attribute((__bridge AXUIElementRef)selected, kAXValueAttribute) boolValue] &&
            ![attribute((__bridge AXUIElementRef)withheld, kAXValueAttribute) boolValue],
            @"Object selection must start empty.");
    press(selected);
    waitName(@"1 of 128 objects selected", nil, NO);
    press(enabledButton(@"Review access"));
    id review = waitName(@"Review database access", @"AXGroup", NO);
    withinName(review, codexLabel, nil, YES);
    press(reviewDisclosure(review, @"Permission details", NO));
    withinName(review, sqliteFixtureName, nil, NO);
    withinName(review, @"read-only main file", nil, NO);
    withinName(review, @"Ask first", nil, NO);
    press(reviewDisclosure(review, @"1 selected object", YES));
    await(@"the exact selected table in the grant review", ^id {
        return within(@[review], ^BOOL(AXUIElementRef element) { return reviewObject(element, sharedObject); }, YES).firstObject;
    });
    require(!within(@[review], ^BOOL(AXUIElementRef element) { return reviewObject(element, withheldObject); }, YES).count,
            @"The grant review must exclude the withheld object.");
    confirmReviewedAccess(review, @"Grant access");
    waitName(@"Access granted", nil, NO);
    screenshot(capture);
    sendStep("sqlite-granted");
    press(enabledButton(@"Back to client"));
    press(enabledButton(@"← All assistants"));
    verifySqlitePreflight(@"list-once", @"List database objects", @"Allow once");
    verifySqlitePreflight(@"list-session", @"List database objects", @"Allow for session");
    verifySqlitePreflight(@"describe-session", @"Read column definitions", @"Allow for session");
    require([fixtureLine() isEqualToString:@"pause"], @"Missing fixture pause request.");
    manageIsolatedCodex();
    press(enabledButton(@"Pause assistant access"));
    waitName(@"Resume assistant access", @"AXButton", NO);
    sendStep("paused");
    require([fixtureLine() isEqualToString:@"resume"], @"Missing fixture resume request.");
    press(enabledButton(@"Resume assistant access"));
    waitName(@"Pause assistant access", @"AXButton", NO);
    press(enabledButton(@"← All assistants"));
    sendStep("resumed");
    verifySqlitePreflight(@"list-deny", @"List database objects", @"Deny");
    require([fixtureLine() isEqualToString:@"revoke-grant"], @"Missing fixture grant revocation request.");
    manageIsolatedCodex();
    waitName([sqliteFixtureName stringByAppendingString:@" / main"], @"AXHeading", NO);
    NSString *revoke = @"Revoke database access…";
    waitName(revoke, @"AXButton", NO);
    require(matches(^BOOL(AXUIElementRef e) {
        return [role(e) isEqualToString:@"AXButton"] && named(e, revoke, NO);
    }, NO).count == 1, @"Only the SQLite fixture grant may be selected for revocation.");
    press(enabledButton(revoke));
    requireReviewTarget(@"Revoke database access?",
        [NSString stringWithFormat:@"End this grant for %@ / %@ / main.", codexLabel, sqliteFixtureName]);
    press(enabledButton(@"Revoke database access"));
    waitName(@"Database access revoked.", nil, NO);
    await(@"the fixture grant to disappear", ^id { return lookup(revoke, @"AXButton", NO) ? nil : @YES; });
    sendStep("sqlite-grant-revoked");
}

int main(int argc, const char *argv[]) {
    @autoreleasepool {
        if (argc < 3 || argc > 5 || !AXIsProcessTrusted()) return 2;
        @try {
            NSString *fixturePath = argc >= 4 ? @(argv[3]) : nil;
            BOOL serverCodex = argc == 5 && [@(argv[4]) isEqualToString:@"--server-codex"];
            BOOL administratorCodex = argc == 5 && [@(argv[4]) isEqualToString:@"--administrator-codex"];
            NSString *sqlitePath = argc == 5 && !serverCodex && !administratorCodex ? @(argv[4]) : nil;
            BOOL exactClient = sqlitePath != nil || serverCodex || administratorCodex;
            if (fixturePath) {
                NSDictionary *env = NSProcessInfo.processInfo.environment;
                NSString *configHome = codexFixtureHome(fixturePath, env);
                NSString *state = env[@"DATASTRATUM_STATE_DIR"];
                NSString *root = configHome.stringByDeletingLastPathComponent;
                if (sqlitePath) verifySqliteFixture(sqlitePath, root, state);
                NSArray<NSString *> *ports = serverCodex ? verifyServerFixtures(env, state) : nil;
                NSString *administratorPassword = administratorCodex ? verifyAdministratorFixture(env, root, state) : nil;
                launchWithFixtureEnvironment(@(argv[1]), YES, NO, NO, NO, nil, env, configHome);
                if (sqlitePath) openSqliteFixture(sqlitePath, root);
                if (serverCodex) {
                    saveServerFixture(serverProfile, ports[0], nil);
                    saveServerFixture(secondServerProfile, ports[1], nil);
                }
                if (administratorCodex) saveServerFixture(administratorProfile, env[@"DS_MCP_SERVER_PORT"], administratorPassword);
            } else {
                launch(@(argv[1]), YES, NO, NO, NO, nil);
            }
            press(waitName(@"Find a command", nil, NO));
            id palette = waitName(@"Command palette", @"AXGroup", NO);
            press(await(@"the AI integrations command", ^id {
                return within(@[palette], ^BOOL(AXUIElementRef e) {
                    return [role(e) isEqualToString:@"AXButton"] && named(e, @"AI integrations", NO);
                }, YES).firstObject;
            }));
            chooseSetup();
            if (fixturePath) {
                changeCodexFixture(fixturePath, NO);
                if (exactClient) waitName(@"Waiting for a pairing request…", nil, NO);
                sendStep("installed");
            } else {
                sendManualConfiguration();
            }

            // The request appears without a code. Review request asks that
            // bridge to show its code; only then does the fixture read it.
            id pending = await(@"Pending request", ^id {
                NSArray *requests = matches(^BOOL(AXUIElementRef e) {
                    if (![role(e) isEqualToString:@"AXButton"]) return NO;
                    for (NSString *s in names(e)) if ([s containsString:@"Review request"]) return YES;
                    return NO;
                }, !exactClient);
                if (exactClient && requests.count) {
                    require(requests.count == 1 && named((__bridge AXUIElementRef)requests.firstObject,
                            [codexLabel stringByAppendingString:@" · "], YES),
                            @"Only the isolated stock Codex request may be paired.");
                }
                return requests.firstObject;
            });
            press(pending);
            sendStep("reviewed");
            NSString *code = fixtureLine();
            require(code.length == 6 &&
                    [code rangeOfCharacterFromSet:[NSCharacterSet characterSetWithCharactersInString:@"0123456789"].invertedSet].location == NSNotFound,
                    @"Missing local code.");
            if (exactClient) waitName(codexLabel, nil, NO);
            focus(waitName(@"One-time code", @"AXTextField", YES));
            insertLine(code);
            press(waitName(@"Confirm pairing", @"AXButton", NO));
            waitName(@"Choose database access", @"AXButton", NO);
            if (!fixturePath) screenshot(@(argv[2]));
            sendStep("paired");

            if (sqlitePath) {
                selectSqliteGrant(@(argv[2]));
            } else if (serverCodex) {
                selectServerGrant(@(argv[2]));
            } else if (administratorCodex) {
                selectAdministratorGrant(@(argv[2]));
            } else if (fixturePath) {
                press(waitName(@"Verify it works", @"AXButton", NO));
                waitName(@"Copy test prompt", @"AXButton", NO);
                require(!lookup(@"Verified. This session requested its DataStratum context.", nil, YES),
                        @"Verification must begin without a successful context receipt.");
                sendStep("verification-ready");
                waitName(@"Verified. This session requested its DataStratum context.", nil, YES);
                screenshot(@(argv[2]));
                press(waitName(@"Done", @"AXButton", NO));
                sendStep("verified");
            }

            require([fixtureLine() isEqualToString:@"revoke"], @"Missing fixture revocation request.");
            press(waitName(@"Revoke client access…", @"AXButton", NO));
            if (exactClient) requireReviewTarget(@"Revoke client access?",
                [NSString stringWithFormat:@"End the registration for %@,", codexLabel]);
            press(waitName(@"Revoke access", @"AXButton", NO));
            waitName(@"Client access revoked", nil, NO);
            sendStep("revoked");

            if (fixturePath) {
                require([fixtureLine() isEqualToString:@"remove"], @"Missing fixture removal request.");
                press(waitName(@"← All assistants", @"AXButton", NO));
                chooseSetup();
                changeCodexFixture(fixturePath, YES);
                sendStep("removed");
            }

            require([fixtureLine() isEqualToString:@"done"], @"Missing fixture completion.");
            closeProduct();
        } @catch(NSException *e) {
            fprintf(stderr,"Mounted MCP acceptance: %s\n",e.reason.UTF8String);
            closeProduct(); return 1;
        }
    }
    return 0;
}
