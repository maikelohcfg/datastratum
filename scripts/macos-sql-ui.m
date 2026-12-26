#import <Cocoa/Cocoa.h>
#import <ApplicationServices/ApplicationServices.h>
#import <libproc.h>
#import <unistd.h>

// Black-box acceptance. Accessibility and keyboard events address only the app we launch.
static AXUIElementRef app;
static NSRunningApplication *product;
static NSString *stage;
static BOOL samplingRSS;
static uint64_t nativePeak, groupPeak;
static NSUInteger mostOwnedProcesses, rssSamples;

static void sampleRSS(void) {
    if (!samplingRSS) return;
    pid_t root = product.processIdentifier;
    NSMutableOrderedSet<NSNumber *> *owned = [NSMutableOrderedSet orderedSetWithObject:@(root)];
    pid_t pids[128];
    // Launch Services may give this instance its own process group. Always include descendants,
    // and do not count unrelated processes from an inherited group.
    if (getpgid(root) == root) {
        int bytes = proc_listpids(PROC_PGRP_ONLY, (uint32_t)root, pids, sizeof(pids));
        for (int i=0; i < bytes / (int)sizeof(pid_t); i++) if (pids[i]>1) [owned addObject:@(pids[i])];
    }
    uint64_t total = 0;
    NSUInteger measured = 0;
    for (NSUInteger i=0; i<owned.count && i<128; i++) {
        pid_t pid = owned[i].intValue;
        int bytes = proc_listpids(PROC_PPID_ONLY, (uint32_t)pid, pids, sizeof(pids));
        for (int j=0; j < bytes / (int)sizeof(pid_t); j++) if (pids[j]>1) [owned addObject:@(pids[j])];
        struct proc_taskinfo info;
        if (proc_pidinfo(pid, PROC_PIDTASKINFO, 0, &info, sizeof(info)) == sizeof(info)) {
            total += info.pti_resident_size;
            if (pid == root) nativePeak = MAX(nativePeak, info.pti_resident_size);
            measured++;
        }
    }
    mostOwnedProcesses = MAX(mostOwnedProcesses, measured);
    groupPeak = MAX(groupPeak, total);
    rssSamples++;
}

static void step(NSString *message) {
    stage = message;
    fprintf(stderr, "macOS workbench: %s\n", message.UTF8String);
}

static void require(BOOL okay, NSString *message) {
    if (!okay) [NSException raise:@"AcceptanceFailure" format:@"%@", message];
}

static id attribute(AXUIElementRef element, CFStringRef name) {
    CFTypeRef value = NULL;
    if (!element || AXUIElementCopyAttributeValue(element, name, &value) != kAXErrorSuccess) return nil;
    return CFBridgingRelease(value);
}

static NSString *string(id value) {
    if ([value isKindOfClass:NSString.class]) return value;
    if ([value isKindOfClass:NSAttributedString.class]) return [value string];
    return @"";
}

static NSString *role(AXUIElementRef e) { return string(attribute(e, kAXRoleAttribute)); }

static NSArray<NSString *> *names(AXUIElementRef e) {
    return @[string(attribute(e, kAXTitleAttribute)), string(attribute(e, kAXDescriptionAttribute)),
             string(attribute(e, kAXValueAttribute)), string(attribute(e, kAXHelpAttribute))];
}

typedef BOOL (^Predicate)(AXUIElementRef);

static NSArray *within(NSArray *roots, Predicate predicate, BOOL stopAtFirst) {
    NSMutableArray *queue = roots ? [roots mutableCopy] : [NSMutableArray array];
    NSMutableArray *found = [NSMutableArray array];
    for (NSUInteger index = 0; index < queue.count && index < 1200; index++) {
        AXUIElementRef current = (__bridge AXUIElementRef)queue[index];
        if (predicate(current)) {
            [found addObject:queue[index]];
            if (stopAtFirst) break;
        }
        NSArray *children = attribute(current, kAXChildrenAttribute);
        if (children) [queue addObjectsFromArray:children];
    }
    return found;
}

static NSArray *matches(Predicate predicate, BOOL stopAtFirst) {
    return within(attribute(app, kAXWindowsAttribute), predicate, stopAtFirst);
}

static BOOL named(AXUIElementRef e, NSString *expected, BOOL prefix) {
    for (NSString *label in names(e)) {
        if (prefix ? [label hasPrefix:expected] : [label isEqualToString:expected]) return YES;
    }
    return NO;
}

static id lookup(NSString *expected, NSString *kind, BOOL prefix) {
    return matches(^BOOL(AXUIElementRef e) {
        return (!kind || [role(e) isEqualToString:kind]) && named(e, expected, prefix);
    }, YES).firstObject;
}

static void nap(NSTimeInterval seconds) {
    [NSRunLoop.currentRunLoop runUntilDate:[NSDate dateWithTimeIntervalSinceNow:seconds]];
    sampleRSS();
}

static id await(NSString *description, id (^probe)(void)) {
    NSDate *end = [NSDate dateWithTimeIntervalSinceNow:18];
    do {
        @autoreleasepool {
            require(!product.terminated, @"Packaged process exited before the check finished.");
            id value = probe();
            if (value) return value;
        }
        nap(0.12);
    } while (end.timeIntervalSinceNow > 0);
    require(NO, [NSString stringWithFormat:@"Timed out waiting for %@.", description]);
    return nil;
}

static id waitName(NSString *expected, NSString *kind, BOOL prefix) {
    return await(expected, ^id { return lookup(expected, kind, prefix); });
}

static void press(id object) {
    AXUIElementRef e = (__bridge AXUIElementRef)object;
    require(AXUIElementPerformAction(e, kAXPressAction) == kAXErrorSuccess, @"The accessibility control could not be pressed.");
    nap(0.10);
}

static void editMenuCommand(NSString *command) {
    id bar = attribute(app, kAXMenuBarAttribute);
    require(bar != nil, @"The packaged application has no accessible menu bar.");
    id edit = within(@[bar], ^BOOL(AXUIElementRef e) {
        return [role(e) isEqualToString:@"AXMenuBarItem"] && named(e, @"Edit", NO);
    }, YES).firstObject;
    require(edit != nil, @"The packaged application has no Edit menu.");
    press(edit);
    NSString *description = [NSString stringWithFormat:@"the application’s enabled Edit → %@ menu item", command];
    id control = await(description, ^id {
        return within(@[edit], ^BOOL(AXUIElementRef e) {
            return [role(e) isEqualToString:@"AXMenuItem"] && named(e, command, YES) && [attribute(e, kAXEnabledAttribute) boolValue];
        }, YES).firstObject;
    });
    AXUIElementRef item = (__bridge AXUIElementRef)control;
    fprintf(stderr, "Native Edit menu item: %s (shortcut %s, enabled %d)\n",
            string(attribute(item, kAXTitleAttribute)).UTF8String,
            string(attribute(item, kAXMenuItemCmdCharAttribute)).UTF8String,
            [attribute(item, kAXEnabledAttribute) boolValue]);
    press(control);
}

static void key(CGKeyCode code, CGEventFlags flags) {
    for (int down = 1; down >= 0; down--) {
        CGEventRef event = CGEventCreateKeyboardEvent(NULL, code, down);
        CGEventSetFlags(event, flags);
        CGEventPostToPid(product.processIdentifier, event);
        CFRelease(event);
    }
    nap(.10);
}

static void raiseWorkbench(void) {
    [product activateWithOptions:0];
    AXUIElementSetAttributeValue(app, kAXFrontmostAttribute, kCFBooleanTrue);
    for (id window in attribute(app, kAXWindowsAttribute)) {
        AXUIElementRef e = (__bridge AXUIElementRef)window;
        if (named(e, @"DataStratum", NO)) {
            AXUIElementPerformAction(e, kAXRaiseAction);
            break;
        }
    }
}

static id focus(id object) {
    AXUIElementRef original = (__bridge AXUIElementRef)object;
    NSString *kind = role(original);
    NSString *label = string(attribute(original, kAXDescriptionAttribute));
    if (!label.length) label = string(attribute(original, kAXTitleAttribute));
    NSDate *end = [NSDate dateWithTimeIntervalSinceNow:8];
    id current = object;
    AXError status = kAXErrorCannotComplete;
    do {
        require(!product.terminated, @"The spawned workbench closed before receiving focus.");
        if (!product.active || status != kAXErrorSuccess) raiseWorkbench();
        AXUIElementRef e = (__bridge AXUIElementRef)current;
        if (e) {
            status = AXUIElementSetAttributeValue(e, kAXFocusedAttribute, kCFBooleanTrue);
            nap(.12);
            id focused = attribute(app, kAXFocusedUIElementAttribute);
            if ([attribute(e, kAXFocusedAttribute) boolValue] ||
                (focused && CFEqual(e, (__bridge CFTypeRef)focused))) return current;
        }
        nap(.14);
        if (kind.length && label.length) current = lookup(label, kind, NO);
    } while (end.timeIntervalSinceNow > 0);
    require(NO, [NSString stringWithFormat:@"The owned %@ control did not receive focus (AX %d).", label, status]);
    return nil;
}

// Unicode keyboard events insert into this exact PID. They do not use the user's clipboard.
static void insertLine(NSString *line) {
    for (NSUInteger offset = 0; offset < line.length;) {
        NSUInteger length = MIN(line.length - offset, 18);
        UniChar chars[18];
        [line getCharacters:chars range:NSMakeRange(offset, length)];
        for (int down = 1; down >= 0; down--) {
            CGEventRef event = CGEventCreateKeyboardEvent(NULL, 0, down);
            CGEventKeyboardSetUnicodeString(event, length, chars);
            CGEventPostToPid(product.processIdentifier, event);
            CFRelease(event);
        }
        offset += length;
        nap(.022);
    }
}

static NSString *selectedSource(id editor) {
    editor = focus(editor);
    key(0, kCGEventFlagMaskCommand);  // Select all inside Monaco.
    AXUIElementRef e = (__bridge AXUIElementRef)editor;
    NSString *selection = string(attribute(e, kAXSelectedTextAttribute));
    // WebKit may expose the full short fixture in AXValue and an empty AXSelectedText.
    return selection.length ? selection : string(attribute(e, kAXValueAttribute));
}

static void fill(id editor, NSString *source) {
    editor = focus(editor);
    key(0, kCGEventFlagMaskCommand);
    NSArray *lines = [source componentsSeparatedByString:@"\n"];
    for (NSUInteger index = 0; index < lines.count; index++) {
        NSString *next = lines[index];
        if (index) {
            key(36, 0);
            // Monaco can insert indentation on Return before WebKit publishes
            // its updated text range. Select the generated prefix with the
            // editor's own beginning-of-line command, then replace it exactly.
            key(123, kCGEventFlagMaskCommand | kCGEventFlagMaskShift);
            if (next.length == 0) {
                AXUIElementRef e = (__bridge AXUIElementRef)editor;
                if (string(attribute(e, kAXSelectedTextAttribute)).length) key(51, 0);
            }
        }
        insertLine(next);
    }
    NSString *readback = selectedSource(editor);
    // The selected-text notification may lag behind recent keyboard input.
    // Re-select in the same control so a late native edit is covered too.
    NSDate *deadline = [NSDate dateWithTimeIntervalSinceNow:2];
    while (![readback isEqualToString:source] && deadline.timeIntervalSinceNow > 0) {
        nap(.12);
        readback = selectedSource(editor);
    }
    if (![readback isEqualToString:source]) {
        NSUInteger common = 0;
        while (common < MIN(source.length, readback.length) &&
               [source characterAtIndex:common] == [readback characterAtIndex:common]) common++;
        NSUInteger start = common > 12 ? common - 12 : 0;
        NSString *expected = [source substringWithRange:NSMakeRange(start, MIN(32,source.length-start))];
        NSString *observed = [readback substringWithRange:NSMakeRange(start, MIN(32,readback.length-start))];
        require(NO, [NSString stringWithFormat:@"Native fixture editor differs at UTF-16 offset %lu (length %lu expected, %lu observed). Expected %@, observed %@.",
            (unsigned long)common, (unsigned long)source.length, (unsigned long)readback.length,
            @[expected], @[observed]]);
    }
    key(126, kCGEventFlagMaskCommand); // Beginning of document, clear selection.
}

static void selectFirstStatements(id editor, NSUInteger lines) {
    focus(editor);
    key(126, kCGEventFlagMaskCommand);
    for (NSUInteger i = 0; i < lines; i++) key(125, kCGEventFlagMaskShift);
    waitName([NSString stringWithFormat:@"Selection · lines 1–%lu", (unsigned long)lines], nil, NO);
}

static void completed(NSUInteger expected) {
    for (NSUInteger i = 1; i <= expected; i++) {
        waitName([NSString stringWithFormat:@"Statement %lu, Completed", (unsigned long)i], @"AXRadioButton", NO);
    }
    require(!lookup([NSString stringWithFormat:@"Statement %lu,", (unsigned long)expected + 1], nil, YES),
            @"The result list contained more than the requested statements.");
}

static CGRect screenshot(NSString *path) {
    if (!path) return CGRectZero;
    require(path.absolutePath && [path.pathExtension.lowercaseString isEqualToString:@"png"], @"Pass an absolute PNG screenshot path.");
    if (!CGPreflightScreenCaptureAccess()) {
        fprintf(stderr, "Window capture unavailable. No system settings changed.\n"); return CGRectZero;
    }
    NSArray *windows = CFBridgingRelease(CGWindowListCopyWindowInfo(kCGWindowListOptionOnScreenOnly | kCGWindowListExcludeDesktopElements, kCGNullWindowID));
    NSNumber *windowID = nil;
    CGRect frame = CGRectZero;
    for (NSDictionary *window in windows) {
        if ([window[(id)kCGWindowOwnerPID] intValue] == product.processIdentifier &&
            [window[(id)kCGWindowLayer] intValue] == 0) {
            NSDictionary *bounds = window[(id)kCGWindowBounds];
            if ([bounds[@"Width"] doubleValue] >= 760 && [bounds[@"Height"] doubleValue] >= 480) {
                windowID = window[(id)kCGWindowNumber];
                require(CGRectMakeWithDictionaryRepresentation((__bridge CFDictionaryRef)bounds, &frame), @"Missing window capture bounds.");
                break;
            }
        }
    }
    require(windowID != nil, @"The spawned application has no capturable workbench window.");
    NSTask *capture = [NSTask new];
    capture.executableURL = [NSURL fileURLWithPath:@"/usr/sbin/screencapture"];
    capture.arguments = @[@"-x", @"-o", [@"-l" stringByAppendingString:windowID.stringValue], path];
    NSError *error = nil;
    require([capture launchAndReturnError:&error], error.localizedDescription ?: @"Could not start window capture.");
    [capture waitUntilExit];
    require(capture.terminationStatus == 0 &&
            [[NSFileManager.defaultManager attributesOfItemAtPath:path error:nil][NSFileSize] unsignedLongLongValue] > 5000,
            @"The test window could not be saved.");
    fprintf(stderr, "Window screenshot: %s\n", path.fileSystemRepresentation);
    return frame;
}

static void exercise(NSString *screenshotPath) {
    NSString *exactID = @"9007199254740993";
    NSString *exactAmount = @"12345678901234567890.123456789012345678";
    NSArray *firstTwo = @[@"SELECT 101 AS first_probe;",
        @"SELECT 9007199254740992::bigint + sample AS exact_id,",
        @"       12345678901234567890.123456789012345678::numeric AS amount,",
        @"       CASE WHEN sample % 2 = 1 THEN NULL ELSE 'settled' END AS note,",
        @"       decode('00ffab', 'hex') AS payload",
        @"FROM generate_series(1, 8) AS s(sample);"];
    NSString *script = [[firstTwo arrayByAddingObject:@"SELECT 303 AS last_probe;"] componentsJoinedByString:@"\n"];
    step(@"Opening New SQL and entering a three-statement script");
    press(waitName(@"New SQL editor", @"AXButton", NO));
    id editor = waitName(@"SQL editor query-1.sql", @"AXTextArea", YES);
    waitName(@"No query results.", nil, NO);
    fill(editor, script);

    step(@"Running the current statement with Command-Return");
    waitName(@"Current statement · line 1", nil, NO);
    key(36, kCGEventFlagMaskCommand);
    completed(1);
    waitName(@"101", @"AXStaticText", NO);

    step(@"Running two complete selected statements");
    selectFirstStatements(editor, firstTwo.count);
    key(36, kCGEventFlagMaskCommand);
    completed(2);
    press(waitName(@"Statement 2, Completed", nil, NO));
    waitName(exactID, @"AXStaticText", NO);
    waitName(exactAmount, @"AXStaticText", NO);
    waitName(@"NULL", @"AXStaticText", NO);
    waitName(@"00 FF AB", @"AXStaticText", NO);
    press(waitName(@"Inspect value", @"AXButton", NO));
    waitName(@"Close inspector", @"AXButton", NO);
    waitName(exactID, @"AXStaticText", NO);
    key(53, 0); // Escape dismisses only the spawned app's dialog.

    step(@"Running the whole tab with the two-statement selection still present");
    selectFirstStatements(editor, firstTwo.count);
    key(36, kCGEventFlagMaskCommand | kCGEventFlagMaskShift);
    completed(3);
    press(waitName(@"Statement 3, Completed", nil, NO));
    waitName(@"303", @"AXStaticText", NO);
    press(waitName(@"Statement 2, Completed", nil, NO));
    press(waitName(@"Messages", @"AXRadioButton", NO));
    waitName(@"Execution scope", nil, NO);
    waitName(@"Command tag", nil, NO);
    press(waitName(@"Results", @"AXRadioButton", NO));
    waitName(exactAmount, @"AXStaticText", NO);
    focus(editor);
    key(126, kCGEventFlagMaskCommand);
    key(125, 0);
    waitName(@"Current statement · lines 2–6", nil, NO);
    screenshot(screenshotPath);

    step(@"Formatting and undoing a long joined query in an unexecuted editor");
    press(waitName(@"New SQL editor", @"AXButton", NO));
    id fresh = waitName(@"SQL editor query-2.sql", @"AXTextArea", YES);
    NSString *pasted = @"with picked as(select 1 as id,'paid;  verified' as note) select p.id,p.note from picked as p join (values (1)) as v(id) on v.id=p.id where p.note is not null; /* keep this comment */";
    fill(fresh, pasted);
    press(waitName(@"Format SQL", @"AXButton", NO));
    waitName(@"Formatted document.", nil, NO);
    NSString *formatted = selectedSource(fresh);
    require([formatted componentsSeparatedByString:@"\n"].count >= 4 && [formatted containsString:@"'paid;  verified'"] &&
            [formatted containsString:@"/* keep this comment */"], @"Formatting did not reflow the query and preserve its SQL text.");
    waitName(@"No query results.", nil, NO);
    key(6, kCGEventFlagMaskCommand); // A single normal Undo.
    require([selectedSource(fresh) isEqualToString:pasted], @"One Undo did not restore the exact original text.");
    waitName(@"Formatting undone.", nil, NO);
    waitName(@"No query results.", nil, NO);
    require(!lookup(@"Statement 1, Completed", nil, NO), @"Format or Undo dispatched a statement.");
    step(@"Applying the physical Shift–Option–F formatter shortcut");
    key(126, kCGEventFlagMaskCommand);
    key(3, kCGEventFlagMaskShift | kCGEventFlagMaskAlternate);
    waitName(@"Undo formatting", @"AXButton", NO);
    waitName(@"Formatted document.", nil, NO);
    require([selectedSource(fresh) isEqualToString:formatted], @"The formatting shortcut did not reproduce the same formatted draft.");
    step(@"Undoing through the native Edit menu and checking its status");
    key(126, kCGEventFlagMaskCommand);
    waitName(@"Current statement · lines ", nil, YES);
    editMenuCommand(@"Undo");
    id focused = attribute(app, kAXFocusedUIElementAttribute);
    AXUIElementRef focusedElement = (__bridge AXUIElementRef)focused;
    fprintf(stderr, "Focus after menu: %s %s\n", role(focusedElement).UTF8String,
            string(attribute(focusedElement, kAXDescriptionAttribute)).UTF8String);
    // The AppKit dispatch is asynchronous. Monaco updates its native text
    // mirror on selection. Wait for the editor's independently parsed scope
    // to shrink before selecting and comparing the entire source.
    waitName(@"Current statement · line 1", nil, NO);
    NSString *afterMenu = selectedSource(fresh);
    fprintf(stderr, "Editor after menu: %s (%lu characters, %lu lines)\n",
            [afterMenu isEqualToString:pasted] ? "original" : [afterMenu isEqualToString:formatted] ? "formatted" : "different",
            (unsigned long)afterMenu.length, (unsigned long)[afterMenu componentsSeparatedByString:@"\n"].count);
    require([afterMenu isEqualToString:pasted], @"Native Edit → Undo did not restore the original draft.");
    waitName(@"Formatting undone.", nil, NO);
    key(126, kCGEventFlagMaskCommand);
    editMenuCommand(@"Redo");
    waitName(@"Formatted document.", nil, NO);
    require([selectedSource(fresh) isEqualToString:formatted], @"Native Edit → Redo did not restore the exact formatted draft.");
    key(126, kCGEventFlagMaskCommand);
    editMenuCommand(@"Undo");
    waitName(@"Formatting undone.", nil, NO);
    require([selectedSource(fresh) isEqualToString:pasted], @"Native Edit → Undo after Redo did not restore the original draft.");
    key(126, kCGEventFlagMaskCommand);
    press(waitName(@"Format SQL", @"AXButton", NO));
    press(waitName(@"Undo formatting", @"AXButton", NO));
    waitName(@"Formatting undone.", nil, NO);
    require([selectedSource(fresh) isEqualToString:pasted], @"The visible Undo formatting action did not restore the original draft.");
    waitName(@"No query results.", nil, NO);
    step(@"Checking standard Edit → Undo in Find data");
    press(waitName(@"Find data", nil, NO));
    // WebKit can expose the modal input through focus before the web area's children.
    id filter = await(@"focus in Find data", ^id {
        id item = attribute(app, kAXFocusedUIElementAttribute);
        AXUIElementRef e = (__bridge AXUIElementRef)item;
        return e && [role(e) isEqualToString:@"AXTextField"] && named(e, @"Search loaded objects", NO) ? item : nil;
    });
    AXUIElementRef field = (__bridge AXUIElementRef)filter;
    NSString *originalFilter = string(attribute(field, kAXValueAttribute));
    require(!originalFilter.length, @"Expected an empty data search in the new fixture state.");
    insertLine(@"desktop");
    await(@"text typed into the ordinary data search", ^id {
        return [string(attribute(field, kAXValueAttribute)) isEqualToString:@"desktop"] ? @YES : nil;
    });
    editMenuCommand(@"Undo");
    await(@"the original data search", ^id {
        return [string(attribute(field, kAXValueAttribute)) isEqualToString:originalFilter] ? @YES : nil;
    });
    key(53, 0);
    waitName(@"SQL editor query-2.sql", @"AXTextArea", YES);
    require([selectedSource(fresh) isEqualToString:pasted], @"Undo in Find data changed the SQL draft.");
    step(@"Packaged screen, exact values, execution scopes and reversible formatting passed");
}

static void exerciseTable(NSString *screenshotPath) {
    step(@"Opening the orders Data tab on the fixture writer");
    press(waitName(@"orders", @"AXButton", NO));
    waitName(@"Table data", nil, NO);
    id next = waitName(@"Next row page", @"AXButton", NO);
    await(@"the first bounded page", ^id { return [attribute((__bridge AXUIElementRef)next, kAXEnabledAttribute) boolValue] ? @YES : nil; });
    press(next);
    id prev = waitName(@"Previous row page", @"AXButton", NO);
    await(@"a previous cursor", ^id { return [attribute((__bridge AXUIElementRef)prev, kAXEnabledAttribute) boolValue] ? @YES : nil; });
    press(prev);
    step(@"Staging one fixture row for deletion");
    id remove = waitName(@"Delete row", @"AXButton", NO);
    await(@"the selected original row", ^id { return [attribute((__bridge AXUIElementRef)remove, kAXEnabledAttribute) boolValue] ? @YES : nil; });
    press(remove);
    press(waitName(@"Stage deletion", @"AXButton", NO));
    id review = waitName(@"Review changes", @"AXButton", NO);
    await(@"the staged deletion", ^id { return [attribute((__bridge AXUIElementRef)review, kAXEnabledAttribute) boolValue] ? @YES : nil; });
    screenshot(screenshotPath);
    step(@"Changing the staged row through a separate SQL editor");
    press(waitName(@"New SQL editor", @"AXButton", NO));
    id editor = waitName(@"SQL editor query-1.sql", @"AXTextArea", YES);
    waitName(@"No query results.", nil, NO);
    fill(editor, @"UPDATE public.orders SET status = 'paid' WHERE id = 1041 AND status = 'open' RETURNING status;");
    waitName(@"Current statement · line 1", nil, NO);
    key(36, kCGEventFlagMaskCommand);
    completed(1);
    waitName(@"paid", @"AXStaticText", NO);

    step(@"Returning to the captured deletion and applying its original review");
    press(waitName(@"public.orders · ", @"AXRadioButton", YES));
    press(waitName(@"Review changes", @"AXButton", NO));
    waitName(@"Review staged changes", nil, NO);
    waitName(@"DELETE FROM ONLY", nil, YES);
    waitName(@"original xmin", nil, NO);
    press(waitName(@"Apply 1 change", @"AXButton", NO));
    press(waitName(@"Resolve conflict", @"AXButton", NO));
    waitName(@"Resolve changed row", nil, NO);
    waitName(@"Expected one affected row, PostgreSQL reported 0. The group rolled back.", nil, NO);
    waitName(@"Original", nil, NO);
    waitName(@"Current database", nil, NO);
    waitName(@"Staged", nil, NO);
    await(@"the conflict comparison row: status, open, paid, Delete row", ^id {
        return matches(^BOOL(AXUIElementRef element) {
            if (![role(element) isEqualToString:@"AXRow"]) return NO;
            for (NSString *label in @[@"status", @"open", @"paid", @"Delete row"]) {
                if (!within(@[(__bridge id)element], ^BOOL(AXUIElementRef child) {
                    return named(child, label, NO);
                }, YES).count) return NO;
            }
            return YES;
        }, YES).firstObject;
    });
    waitName(@"Current PostgreSQL row version · ", nil, YES);

    step(@"Rebasing on the current row and reviewing the deletion again");
    press(waitName(@"Rebase draft", @"AXButton", NO));
    waitName(@"Draft rebased. Review again before applying.", nil, NO);
    require(!lookup(@"Apply 1 change", @"AXButton", NO), @"Rebasing exposed Apply before a new review.");
    press(waitName(@"Review changes", @"AXButton", NO));
    waitName(@"Review staged changes", nil, NO);
    waitName(@"DELETE FROM ONLY", nil, YES);
    waitName(@"original xmin", nil, NO);
    press(waitName(@"Apply 1 change", @"AXButton", NO));
    waitName(@"Saved 1 row.", nil, NO);
    await(@"the saved draft cleared from the Data toolbar", ^id {
        return !lookup(@"Review changes", @"AXButton", NO) ? @YES : nil;
    });
}

static BOOL inSystemPicker = NO;

static void nativePanelNavigation(CGKeyCode keyCode, CGEventFlags modifiers) {
    // AppKit handles these two panel key equivalents through WindowServer. Text is set
    // directly on the owned Go to Folder field. Check frontmost ownership before delivery.
    require((keyCode == 5 && modifiers==(kCGEventFlagMaskCommand | kCGEventFlagMaskShift)) ||
            (keyCode == 36 && !modifiers), @"Unexpected system-panel navigation key.");
    NSRunningApplication *front = NSWorkspace.sharedWorkspace.frontmostApplication;
    if (front.processIdentifier != product.processIdentifier) {
        [product activateWithOptions:0];
        nap(.2);
        front = NSWorkspace.sharedWorkspace.frontmostApplication;
    }
    require(front.processIdentifier==product.processIdentifier,
            [NSString stringWithFormat:@"The fixture Save sheet is not frontmost (%@).",front.bundleIdentifier]);
    for (int down=1; down>=0; down--) {
        CGEventRef event = CGEventCreateKeyboardEvent(NULL, keyCode, down);
        CGEventSetFlags(event,modifiers);
        CGEventPost(kCGSessionEventTap,event);
        CFRelease(event);
    }
    nap(.3);
}

static id enabledButton(NSString *label) {
    return await(label, ^id {
        id button = lookup(label, @"AXButton", NO);
        return button && [attribute((__bridge AXUIElementRef)button, kAXEnabledAttribute) boolValue] ? button : nil;
    });
}

static void expandExplorerBranch(NSString *label) {
    NSString *prefix = [label stringByAppendingString:@" "];
    id (^branch)(void) = ^id {
        return matches(^BOOL(AXUIElementRef element) {
            NSString *elementRole = role(element);
            if ((![elementRole isEqualToString:@"AXButton"] && ![elementRole isEqualToString:@"AXDisclosureTriangle"])
                || !attribute(element, kAXExpandedAttribute)) return NO;
            for (NSString *name in names(element))
                if ([name isEqualToString:label] || [name hasPrefix:prefix]) return YES;
            return NO;
        }, YES).firstObject;
    };
    id item = await(label, branch);
    if (![attribute((__bridge AXUIElementRef)item, kAXExpandedAttribute) boolValue]) press(item);
    await([@"Expanded " stringByAppendingString:label], ^id {
        id expanded = branch();
        return expanded && [attribute((__bridge AXUIElementRef)expanded, kAXExpandedAttribute) boolValue] ? expanded : nil;
    });
}

static void selectExplorerServerAction(NSString *label, NSString *action) {
    press(waitName([@"Actions for " stringByAppendingString:label], nil, NO));
    press(enabledButton(action));
}

static id builderPopup(NSString *label) {
    return matches(^BOOL(AXUIElementRef e) {
        return [role(e) isEqualToString:@"AXPopUpButton"] &&
            ([string(attribute(e, kAXTitleAttribute)) isEqualToString:label] ||
             [string(attribute(e, kAXDescriptionAttribute)) isEqualToString:label]);
    }, YES).firstObject;
}

static void builderChoice(NSString *label, NSUInteger index, NSString *expected) {
    NSString *(^value)(void) = ^NSString *{
        return string(attribute((__bridge AXUIElementRef)builderPopup(label), kAXValueAttribute));
    };
    if ([value() hasPrefix:expected]) return;
    for (NSUInteger attempt = 0; attempt < 3; attempt++) {
        id select = await(label, ^id { return builderPopup(label); });
        focus(select);
        press(select);
        nap(.35);
        // The open menu can belong directly to the app rather than its web window.
        id option = within(@[select, (__bridge id)app], ^BOOL(AXUIElementRef e) {
            return [role(e) isEqualToString:@"AXMenuItem"] && named(e, expected, YES);
        }, YES).firstObject;
        if (option) {
            press(option);
        } else {
            key(115, 0);
            nap(.15);
            for (NSUInteger i = 0; i < index; i++) key(125, 0);
            key(36, 0);
        }
        NSDate *until = [NSDate dateWithTimeIntervalSinceNow:1.5];
        do {
            if ([value() hasPrefix:expected]) return;
            nap(.12);
        } while (until.timeIntervalSinceNow > 0);
        // Dismiss any menu still tracking keys before reacquiring this same control.
        if ([attribute((__bridge AXUIElementRef)select, kAXExpandedAttribute) boolValue])
            key(53, 0);
        fprintf(stderr, "Selecting %s: expected %s, observed %s\n", label.UTF8String, expected.UTF8String, value().UTF8String);
    }
    require(NO, [NSString stringWithFormat:@"Could not choose %@ in %@ (current %@).", expected, label, value()]);
}

static void builderAlias(NSString *name) {
    focus(waitName(@"Output name", @"AXTextField", NO));
    key(0, kCGEventFlagMaskCommand);
    insertLine(name);
    key(36, 0); // Submit this output form.
}

static void exerciseParameters(NSString *screenshotPath) {
    NSString *amount = @"9007199254740993.0700";
    NSString *source = @"SELECT :amount::numeric AS amount,\n"
                        "       :memo::text AS memo, $3::text AS note;\n"
                        "SELECT :amount::text AS repeated_amount, sample_id\n"
                        "FROM public.desktop_tls_sample;";
    step(@"Opening two statements with named and positional parameters");
    press(waitName(@"New SQL editor", @"AXButton", NO));
    id editor = waitName(@"SQL editor query-1.sql", @"AXTextArea", YES);
    fill(editor, source);
    press(enabledButton(@"Run all"));
    waitName(@"Values required", nil, NO);
    waitName(@"No query results.", nil, NO);
    focus(waitName(@"Value for :amount", @"AXTextArea", NO));
    insertLine(amount);
    builderChoice(@"Value kind for :memo", 2, @"Empty text");
    builderChoice(@"Value kind for $3", 3, @"SQL NULL");
    waitName(@"3 of 3 supplied", nil, NO);
    press(enabledButton(@"Keep editing"));
    waitName(@"No query results.", nil, NO);

    step(@"Expiring a fully supplied review and executing only the revised SQL");
    press(enabledButton(@"Run all"));
    waitName(@"3 of 3 supplied", nil, NO);
    fill(editor, [source stringByAppendingString:@"\n-- Checked on this session."]);
    press(enabledButton(@"Review again"));
    waitName(@"3 of 3 supplied", nil, NO);
    id finalRun = enabledButton(@"Run 2 statements");
    waitName(@"No query results.", nil, NO);
    screenshot(screenshotPath);
    press(finalRun);
    completed(2);
    waitName(amount, @"AXStaticText", NO);
    waitName(@"Empty text", @"AXStaticText", NO);
    waitName(@"NULL", @"AXStaticText", NO);
    press(waitName(@"Statement 2, Completed", nil, NO));
    waitName(amount, @"AXStaticText", NO);
    waitName(@"74041", @"AXStaticText", NO);

    step(@"Checking that a second SQL editor starts with unset parameters");
    press(waitName(@"New SQL editor", @"AXButton", NO));
    id second = waitName(@"SQL editor query-2.sql", @"AXTextArea", YES);
    fill(second, @"SELECT :amount::numeric;");
    press(enabledButton(@"Run all"));
    waitName(@"0 of 1 supplied", nil, NO);
    waitName(@"Values required", nil, NO);
    waitName(@"No query results.", nil, NO);
    press(enabledButton(@"Keep editing"));
}

#include "macos-estimate-ui.m"
#include "macos-history-ui.m"
#include "macos-drafts-ui.m"
#include "macos-mongo-ui.m"

static void exerciseBuilder(NSString *screenshotPath) {
    step(@"Opening the query builder from the orders Data tab");
    press(enabledButton(@"orders"));
    press(enabledButton(@"Query builder"));
    press(enabledButton(@"Add join"));
    press(enabledButton(@"Apply join"));
    waitName(@"Edit join", @"AXButton", NO);

    step(@"Projecting customers and aggregating exact paid totals");
    press(enabledButton(@"Edit id"));
    builderChoice(@"Field", 4, @"customers.id");
    builderAlias(@"customer_id");
    press(enabledButton(@"Add column"));
    builderChoice(@"Field", 5, @"customers.name");
    builderAlias(@"customer_name");
    press(enabledButton(@"Add column"));
    builderChoice(@"Expression", 1, @"COUNT(*)");
    builderAlias(@"order_count");
    press(enabledButton(@"Add column"));
    builderChoice(@"Expression", 3, @"SUM");
    builderChoice(@"Field", 2, @"orders.total");
    builderAlias(@"paid_total");

    press(enabledButton(@"Add filter"));
    builderChoice(@"Column", 2, @"orders.status");
    focus(waitName(@"Filter value", @"AXTextArea", NO));
    insertLine(@"paid");
    press(enabledButton(@"Add filter"));
    press(enabledButton(@"Edit options"));
    press(enabledButton(@"Add sort"));
    builderChoice(@"Sort output 1", 3, @"paid_total");
    builderChoice(@"Sort direction 1", 1, @"DESC");
    press(enabledButton(@"Add sort"));
    press(enabledButton(@"Apply options"));
    id handoff = enabledButton(@"Open in SQL editor");
    screenshot(screenshotPath);
    press(handoff);

    step(@"Editing the generated SQL and running it once in the SQL workspace");
    id editor = waitName(@"SQL editor query-1.sql", @"AXTextArea", YES);
    waitName(@"No query results.", nil, NO);
    NSString *original = selectedSource(editor);
    require([original containsString:@"pg_catalog.sum("] && [original containsString:@"INNER JOIN"] &&
            [original containsString:@"WHERE"] && [original containsString:@"DESC NULLS LAST"],
            @"The editor did not receive the composed query.");
    key(126, kCGEventFlagMaskCommand);
    insertLine(@"/* checked */ ");
    press(enabledButton(@"Run all"));
    completed(1);
    waitName(@"28.52", @"AXStaticText", NO);
    waitName(@"9.90", @"AXStaticText", NO);
    waitName(@"Customer 16", @"AXStaticText", NO);

    step(@"Opening a second independent draft from the same builder");
    press(waitName(@"orders · builder", @"AXRadioButton", NO));
    press(enabledButton(@"Open in SQL editor"));
    id second = waitName(@"SQL editor query-2.sql", @"AXTextArea", YES);
    waitName(@"No query results.", nil, NO);
    require([original isEqualToString:selectedSource(second)], @"A SQL edit changed the original builder draft.");
    press(waitName(@"query-1.sql", @"AXRadioButton", NO));
    require([selectedSource(waitName(@"SQL editor query-1.sql", @"AXTextArea", YES)) containsString:@"/* checked */"],
            @"The first SQL draft lost its independent edit.");
}

static void pressPickerButton(NSString *label, BOOL (^advanced)(void)) {
    __block BOOL attempted = NO;
    __block NSTimeInterval nextAttempt = 0;
    NSString *description = [NSString stringWithFormat:@"the native %@ action", label];
    await(description, ^id {
        // AppKit can invalidate the accessibility object while it is dismissing a sheet.
        // Observe the expected next state before retrying the same named, enabled control.
        if (attempted && advanced()) return @YES;
        NSTimeInterval now = NSProcessInfo.processInfo.systemUptime;
        if (now < nextAttempt) return nil;
        id button = lookup(label, @"AXButton", NO);
        if (!button || ![attribute((__bridge AXUIElementRef)button, kAXEnabledAttribute) boolValue]) return nil;
        attempted = YES;
        AXError status = AXUIElementPerformAction((__bridge AXUIElementRef)button, kAXPressAction);
        if (status == kAXErrorSuccess) return @YES;
        // macOS also returns AttributeUnsupported while transferring Save to the native
        // overwrite confirmation. Verify that next sheet even when AX reports this result.
        require(status == kAXErrorInvalidUIElement || status == kAXErrorCannotComplete ||
                status == kAXErrorAttributeUnsupported,
                [NSString stringWithFormat:@"The native %@ action returned AX %d.", label, status]);
        nextAttempt = NSProcessInfo.processInfo.systemUptime + 1;
        return nil;
    });
    nap(.12);
}

static void pickExport(NSString *directory, NSString *basename, BOOL replace, BOOL cancelFirst) {
    require([basename isEqualToString:basename.lastPathComponent], @"Expected a fixture filename.");
    NSString *display = [NSProcessInfo.processInfo.environment[@"DATASTRATUM_EXPORT_TEST_DIRECTORY"]
        stringByAppendingPathComponent:basename];
    BOOL (^showingSave)(void) = ^BOOL{ return lookup(@"Save", @"AXButton", NO) != nil; };
    BOOL (^showingDestination)(void) = ^BOOL{ return lookup(display, nil, NO) != nil; };
    inSystemPicker = YES;
    pressPickerButton(@"Choose destination…", showingSave);
    waitName(@"Save", @"AXButton", NO);
    if (cancelFirst) {
        pressPickerButton(@"Cancel", ^BOOL{ return !showingSave(); });
        await(@"picker dismissal", ^id { return !showingSave() ? @YES : nil; });
        require(![attribute((__bridge AXUIElementRef)waitName(@"Start export", @"AXButton", NO), kAXEnabledAttribute) boolValue],
                @"Dismissing the native picker authorized a destination.");
        pressPickerButton(@"Choose destination…", showingSave);
        waitName(@"Save", @"AXButton", NO);
    }
    // Confirm the attached sheet, the private fixture folder and the offered filename before Save.
    AXUIElementRef saveControl = (__bridge AXUIElementRef)waitName(@"Save", @"AXButton", NO);
    pid_t panelPID = 0;
    require(AXUIElementGetPid(saveControl, &panelPID) == kAXErrorSuccess && panelPID > 1,
            @"The owned Save sheet did not provide its accessibility process.");
    id disclosure = matches(^BOOL(AXUIElementRef e) {
        return [role(e) isEqualToString:@"AXDisclosureTriangle"] &&
            [string(attribute(e,kAXIdentifierAttribute)) isEqualToString:@"NS_OPEN_SAVE_DISCLOSURE_TRIANGLE"];
    },YES).firstObject;
    if (disclosure && ![attribute((__bridge AXUIElementRef)disclosure,kAXValueAttribute) boolValue]) {
        press(disclosure);
        await(@"expanded native file browser", ^id {
            return [attribute((__bridge AXUIElementRef)disclosure,kAXValueAttribute) boolValue] ? @YES : nil;
        });
    }
    BOOL (^directoryShown)(void) = ^BOOL{
        NSString *proof = [@"folder-proof-" stringByAppendingString:directory.lastPathComponent];
        if (lookup(proof, nil, NO)) return YES;
        return matches(^BOOL(AXUIElementRef element) {
            NSString *r = role(element);
            return ([r isEqualToString:@"AXPopUpButton"] || [r isEqualToString:@"AXButton"] ||
                    [r isEqualToString:@"AXMenuButton"] || [r isEqualToString:@"AXPathComponent"]) &&
                    named(element, directory.lastPathComponent, NO);
        }, YES).count != 0;
    };
    id filename = waitName(basename, @"AXTextField", NO);
    if (!directoryShown()) {
        focus(filename);
        nativePanelNavigation(5, kCGEventFlagMaskCommand | kCGEventFlagMaskShift);
        id sheet = await(@"the native Go to Folder sheet", ^id {
            return matches(^BOOL(AXUIElementRef e) {
                return [string(attribute(e, kAXIdentifierAttribute)) isEqualToString:@"GoToWindow"];
            }, YES).firstObject;
        });
        id locator = await(@"the path input in Go to Folder", ^id {
            return within(@[sheet], ^BOOL(AXUIElementRef e) {
                return [role(e) isEqualToString:@"AXTextField"] || [role(e) isEqualToString:@"AXComboBox"];
            }, YES).firstObject;
        });
        AXUIElementRef field = (__bridge AXUIElementRef)locator;
        require(AXUIElementSetAttributeValue(field, kAXValueAttribute, (__bridge CFStringRef)directory) == kAXErrorSuccess,
                @"The private folder could not be set in the owned locator.");
        await(@"the exact fixture path in Go to Folder", ^id {
            return [string(attribute(field, kAXValueAttribute)).stringByStandardizingPath
                isEqualToString:directory.stringByStandardizingPath] ? @YES : nil;
        });
        nap(1); // Allow AppKit to resolve the typed folder before accepting its completion.
        id go = lookup(@"Go", @"AXButton", NO);
        if (go && [attribute((__bridge AXUIElementRef)go, kAXEnabledAttribute) boolValue]) pressPickerButton(@"Go", directoryShown);
        else nativePanelNavigation(36, 0);
        await(@"the private fixture folder in the native Save panel", ^id { return directoryShown() ? @YES : nil; });
    }
    require(lookup(basename, @"AXTextField", NO) != nil, @"The native Save As name does not match this export.");
    pressPickerButton(@"Save", ^BOOL{ return replace ? lookup(@"Replace", @"AXButton", NO) != nil : showingDestination(); });
    if (replace) pressPickerButton(@"Replace", showingDestination);
    waitName(display, nil, NO);
    inSystemPicker = NO;
}

#include "macos-mongo-profile-ui.m"
#include "macos-mongo-edit-ui.m"
#include "macos-mongo-aggregation-ui.m"
#include "macos-key-ui.m"
#include "macos-key-profile-ui.m"
#include "macos-mysql-profile-ui.m"
#include "macos-mysql-catalog-ui.m"
#include "macos-mysql-editor-ui.m"
#include "macos-mysql-table-ui.m"

static void exportRows(NSString *directory, NSString *format, NSString *basename, NSUInteger rows,
                       BOOL wholeWithFilter, BOOL cancelJob) {
    press(enabledButton(@"Export…"));
    waitName(@"Export table", nil, NO);
    id option = await(format, ^id {
        id radio = lookup(format, @"AXRadioButton", NO);
        return radio && [attribute((__bridge AXUIElementRef)radio, kAXEnabledAttribute) boolValue] ? radio : nil;
    });
    press(option);
    if (wholeWithFilter) press(waitName(@"Entire table", @"AXRadioButton", YES));
    pickExport(directory, basename, cancelJob, [basename isEqualToString:@"export_records.csv"]);
    id startButton = enabledButton(@"Start export");
    samplingRSS = rows == 1000000;
    sampleRSS();
    press(startButton);
    waitName(basename, nil, NO);
    if (cancelJob) {
        waitName(@"Writing temporary file", nil, NO);
        double cancelAt = NSProcessInfo.processInfo.systemUptime;
        press(enabledButton(@"Cancel export"));
        waitName(@"Cancellation confirmed.", nil, NO);
        fprintf(stderr, "Packaged cancellation: %.0f ms from Cancel press to confirmed state.\n",
                (NSProcessInfo.processInfo.systemUptime-cancelAt)*1000);
        return;
    }
    if (rows == 1000000) {
        waitName(@"Writing temporary file", nil, NO);
        double requested = NSProcessInfo.processInfo.systemUptime;
        press(enabledButton(@"Next page"));
        waitName(@"2024-01-01T00:01:41", nil, YES);
        double acknowledged = NSProcessInfo.processInfo.systemUptime;
        require(lookup(@"Cancel export", @"AXButton", NO) != nil, @"The export had already stopped when the next grid page rendered.");
        fprintf(stderr, "Packaged million-row browse: second 100-row page visible %.0f ms after Next, while export remained active.\n",
                (acknowledged-requested)*1000);
    }
    waitName(@"File published", nil, NO);
    if (rows == 1000000) {
        sampleRSS(); samplingRSS = NO;
        require(nativePeak && groupPeak && rssSamples, @"No resource samples were available from the owned application.");
        fprintf(stderr, "Packaged million-row sampled peak RSS: native %llu bytes; owned process group/descendants %llu bytes "
            "(maximum %lu processes, %lu accessibility-loop samples; excludes independently hosted XPC services).\n",
            nativePeak, groupPeak, (unsigned long)mostOwnedProcesses, (unsigned long)rssSamples);
    }
    press(enabledButton(@"Job details"));
    waitName(@"Export job details", nil, NO);
    waitName([NSProcessInfo.processInfo.environment[@"DATASTRATUM_EXPORT_TEST_DIRECTORY"] stringByAppendingPathComponent:basename], nil, NO);
    waitName(@"Rows written", nil, NO);
    waitName(rows==1000000 ? @"1,000,000" : [NSString stringWithFormat:@"%lu", (unsigned long)rows], nil, NO);
    press(enabledButton(@"Done"));
}

static void exerciseExports(NSString *screenshotPath) {
    NSString *directory = [NSProcessInfo.processInfo.environment[@"DATASTRATUM_EXPORT_TEST_DIRECTORY"]
                              stringByResolvingSymlinksInPath];
    NSString *parent = directory.stringByDeletingLastPathComponent;
    BOOL isDir = NO;
    require([directory.lastPathComponent hasPrefix:@"exports-"] && [parent.lastPathComponent hasPrefix:@"datastratum-tls-"] &&
            [parent.stringByDeletingLastPathComponent isEqualToString:NSTemporaryDirectory().stringByStandardizingPath.stringByResolvingSymlinksInPath] &&
            [NSFileManager.defaultManager fileExistsAtPath:directory isDirectory:&isDir] && isDir,
            @"Expected the private export directory created by the disposable TLS runner.");
    step(@"Exporting the complete fixture table through native Save As to CSV");
    press(enabledButton(@"export_records"));
    waitName(@"Table data", nil, NO);
    exportRows(directory, @"CSV", @"export_records.csv", 513, NO, NO);
    step(@"Applying the visible table filter and exporting JSON");
    press(enabledButton(@"Filter"));
    press(enabledButton(@"Add filter"));
    id input = focus(waitName(@"Filter value 1", @"AXTextField", NO));
    insertLine(@"selected");
    require([string(attribute((__bridge AXUIElementRef)input,kAXValueAttribute)) isEqualToString:@"selected"],
            @"The native WebView did not receive the exact filter value.");
    press(enabledButton(@"Apply filter"));
    exportRows(directory, @"JSON", @"export_records-filtered.json", 171, NO, NO);
    step(@"Choosing the entire table while the filter is active and exporting typed Parquet");
    exportRows(directory, @"Parquet", @"export_records.parquet", 513, YES, NO);
    screenshot(screenshotPath);
    step(@"Browsing one million rows during a whole-table CSV export");
    double openedAt = NSProcessInfo.processInfo.systemUptime;
    press(enabledButton(@"export_million"));
    waitName(@"2024-01-01T00:00:01", nil, YES);
    fprintf(stderr, "Packaged million-row browse: first 100-row page visible %.0f ms after opening the table.\n",
            (NSProcessInfo.processInfo.systemUptime-openedAt)*1000);
    exportRows(directory, @"CSV", @"export_million.csv", 1000000, NO, NO);
    step(@"Cancelling a streaming export after confirming replacement of an existing fixture file");
    press(enabledButton(@"export_wait"));
    waitName(@"Table data", nil, NO);
    exportRows(directory, @"CSV", @"export_wait.csv", 0, NO, YES);
}

static void dumpWindow(void) {
    if (!app) return;
    CFArrayRef attrs = NULL;
    AXError status = AXUIElementCopyAttributeNames(app, &attrs);
    NSUInteger windows = [(NSArray *)attribute(app, kAXWindowsAttribute) count];
    NSRunningApplication *running = [NSRunningApplication runningApplicationWithProcessIdentifier:product.processIdentifier];
    fprintf(stderr, "  owned target AX status %d, windows %lu, launched %d, active %d\n",
            status, (unsigned long)windows, running.finishedLaunching, running.active);
    if (attrs) CFRelease(attrs);
    __block NSInteger count = 0;
    matches(^BOOL(AXUIElementRef e) {
        if (count++ < 125) {
            NSMutableArray *labels = [NSMutableArray array];
            for (NSString *label in names(e)) {
                if (label.length && ![labels containsObject:label]) {
                    [labels addObject:[label substringToIndex:MIN(label.length, 105)]];
                }
            }
            fprintf(stderr, "  %s %s\n", role(e).UTF8String, [labels componentsJoinedByString:@" | "].UTF8String);
        }
        return NO;
    }, NO);
}

static void launchWithFixtureEnvironment(NSString *binary, BOOL inspect, BOOL table, BOOL builder, BOOL mongo, NSString *keyEngine,
                                         NSDictionary *env, NSString *isolatedCodexHome) {
    require([binary.lastPathComponent isEqualToString:@"datastratum-desktop"] &&
            [binary containsString:@".app/Contents/MacOS/"] &&
            [NSFileManager.defaultManager isExecutableFileAtPath:binary], @"Expected a packaged DataStratum executable.");
    if (keyEngine) {
        require([env[@"DS_KEY_HOST"] isEqualToString:@"127.0.0.1"] && [env[@"DS_KEY_PORT"] integerValue] > 0 &&
                ([@[@"ds_reader", @"ds_noinfo"] containsObject:env[@"DS_KEY_USERNAME"]]) && [env[@"DATASTRATUM_STATE_DIR"] length] &&
                [NSFileManager.defaultManager isReadableFileAtPath:env[@"DS_KEY_PASSWORD_FILE"]] &&
                [NSFileManager.defaultManager isReadableFileAtPath:env[@"DS_KEY_CA_FILE"]],
                @"Run against the dedicated local Redis/Valkey TLS fixture.");
    } else if (mongo) {
        require([env[@"DS_MONGO_HOST"] isEqualToString:@"127.0.0.1"] && [env[@"DS_MONGO_PORT"] integerValue] > 0 &&
                [env[@"DS_MONGO_DATABASE"] isEqualToString:@"ds_collection_proof"] &&
                [env[@"DS_MONGO_USERNAME"] isEqualToString:@"ds_find_only"] &&
                [env[@"DS_MONGO_AUTH_DATABASE"] isEqual:env[@"DS_MONGO_DATABASE"]] &&
                [env[@"DATASTRATUM_STATE_DIR"] length] &&
                [NSFileManager.defaultManager isReadableFileAtPath:env[@"DS_MONGO_PASSWORD_FILE"]] &&
                [NSFileManager.defaultManager isReadableFileAtPath:env[@"DS_MONGO_CA_FILE"]],
                @"Run through the project-owned collection-scoped MongoDB TLS fixture.");
    } else if (!inspect) {
        BOOL comparison = !table && !builder && [@[@"orders_dev", @"orders_staging"] containsObject:env[@"PGDATABASE"]] &&
            ([env[@"PGUSER"] isEqualToString:@"ds_shell_reader"] ||
             ([env[@"PGUSER"] isEqualToString:@"ds_limited"] && [env[@"PGDATABASE"] isEqualToString:@"orders_staging"]));
        require([env[@"PGHOST"] isEqualToString:@"postgres.datastratum.test"] &&
                [env[@"PGHOSTADDR"] isEqualToString:@"127.0.0.1"] &&
                (comparison || ([env[@"PGUSER"] isEqualToString:table ? @"ds_table_writer" : @"ds_shell_reader"] &&
                [env[@"PGDATABASE"] isEqualToString:builder ? @"ds_builder_fixture" : @"postgres"])) && [env[@"PGPORT"] integerValue] > 0 &&
                [env[@"PGPASSWORD"] length] && [env[@"DATASTRATUM_STATE_DIR"] length] &&
                [NSFileManager.defaultManager isReadableFileAtPath:env[@"PGSSLROOTCERT"]],
                @"Run through the project-owned restricted TLS fixture.");
    } else {
        require([env[@"DATASTRATUM_STATE_DIR"] length], @"The disconnected probe requires a fresh DATASTRATUM_STATE_DIR.");
    }
    NSURL *url = [NSURL fileURLWithPath:binary];
    NSURL *bundle = url.URLByDeletingLastPathComponent.URLByDeletingLastPathComponent.URLByDeletingLastPathComponent;
    NSWorkspaceOpenConfiguration *config = NSWorkspaceOpenConfiguration.configuration;
    config.createsNewApplicationInstance = YES;
    config.activates = YES;
    config.addsToRecentItems = NO;
    NSString *engine = keyEngine ?: (mongo ? @"mongodb" : nil);
    config.arguments = inspect ? @[] : engine ? @[@"--connect-env", @"--engine", engine] : @[@"--connect-env"];
    NSMutableDictionary *fixtureEnvironment = [NSMutableDictionary dictionary];
    NSArray *keys = inspect ? @[@"DATASTRATUM_STATE_DIR"] :
        @[@"DATASTRATUM_STATE_DIR", @"PGHOST", @"PGHOSTADDR", @"PGPORT", @"PGUSER", @"PGDATABASE", @"PGSSLROOTCERT", @"PGPASSWORD"];
    if (mongo) keys = @[@"DATASTRATUM_STATE_DIR", @"DS_MONGO_HOST", @"DS_MONGO_PORT", @"DS_MONGO_DATABASE",
                        @"DS_MONGO_AUTH_DATABASE", @"DS_MONGO_USERNAME", @"DS_MONGO_PASSWORD_FILE", @"DS_MONGO_CA_FILE"];
    if (keyEngine) keys = @[@"DATASTRATUM_STATE_DIR", @"DS_KEY_HOST", @"DS_KEY_PORT", @"DS_KEY_USERNAME",
                            @"DS_KEY_PASSWORD_FILE", @"DS_KEY_CA_FILE", @"DATASTRATUM_CONNECTION_NAME", @"DATASTRATUM_ENVIRONMENT"];
    for (NSString *name in keys) fixtureEnvironment[name] = env[name];
    if (isolatedCodexHome) {
        require(inspect, @"The isolated assistant configuration is for the disconnected fixture only.");
        fixtureEnvironment[@"CODEX_HOME"] = isolatedCodexHome;
    }
    config.environment = fixtureEnvironment;
    __block BOOL finished = NO;
    __block NSError *error = nil;
    [NSWorkspace.sharedWorkspace openApplicationAtURL:bundle configuration:config completionHandler:^(NSRunningApplication *instance, NSError *reason) {
        dispatch_async(dispatch_get_main_queue(), ^{ product = instance; error = reason; finished = YES; });
    }];
    NSDate *end = [NSDate dateWithTimeIntervalSinceNow:18];
    while (!finished && end.timeIntervalSinceNow > 0) nap(.08);
    require(finished && product != nil, error.localizedDescription ?: @"Launch Services did not open the package.");
    require([product.executableURL.URLByResolvingSymlinksInPath.path isEqualToString:url.URLByResolvingSymlinksInPath.path],
            @"Launch Services did not open the requested packaged executable.");
    app = AXUIElementCreateApplication(product.processIdentifier);
    AXUIElementSetMessagingTimeout(app, 1.2);
    raiseWorkbench();
    AXUIElementSetAttributeValue(app, CFSTR("AXEnhancedUserInterface"), kCFBooleanTrue);
    AXUIElementSetAttributeValue(app, CFSTR("AXManualAccessibility"), kCFBooleanTrue);
}

static void launchWithEnvironment(NSString *binary, BOOL inspect, BOOL table, BOOL builder, BOOL mongo, NSString *keyEngine, NSDictionary *env) {
    launchWithFixtureEnvironment(binary, inspect, table, builder, mongo, keyEngine, env, nil);
}

static void launch(NSString *binary, BOOL inspect, BOOL table, BOOL builder, BOOL mongo, NSString *keyEngine) {
    launchWithEnvironment(binary, inspect, table, builder, mongo, keyEngine, NSProcessInfo.processInfo.environment);
}

static void closeProduct(void) {
    if (product && !product.terminated) {
        [product terminate];
        NSDate *end = [NSDate dateWithTimeIntervalSinceNow:3];
        while (!product.terminated && end.timeIntervalSinceNow > 0) nap(.04);
        if (!product.terminated) [product forceTerminate];
    }
    if (app) CFRelease(app);
}

int main(int argc, const char *argv[]) {
    @autoreleasepool {
        if (!AXIsProcessTrusted()) { fprintf(stderr, "Accessibility is unavailable to this process. No settings changed.\n"); return 2; }
        NSArray<NSString *> *args = NSProcessInfo.processInfo.arguments;
        if (argc == 2 && [args[1] isEqualToString:@"--check-ax"]) {
            printf("Accessibility available. Window capture %s.\n", CGPreflightScreenCaptureAccess() ? "available" : "unavailable");
            return 0;
        }
        NSDictionary *session = CFBridgingRelease(CGSessionCopyCurrentDictionary());
        if ([session[@"CGSSessionScreenIsLocked"] boolValue]) {
            fprintf(stderr, "The console is locked. Unlock the Mac to run the packaged workbench accessibility check.\n");
            return 2;
        }
        BOOL inspect = argc == 3 && [args[1] isEqualToString:@"--probe"];
        BOOL table = argc >= 3 && [args[2] isEqualToString:@"--table"];
        BOOL exporting = argc >= 3 && [args[2] isEqualToString:@"--export"];
        BOOL builder = argc >= 3 && [args[2] isEqualToString:@"--builder"];
        BOOL parameters = argc >= 3 && [args[2] isEqualToString:@"--parameters"];
        BOOL estimate = argc >= 3 && [args[2] isEqualToString:@"--estimate"];
        BOOL history = argc >= 3 && [args[2] isEqualToString:@"--history"];
        BOOL draftsRestart = argc >= 3 && [args[2] isEqualToString:@"--drafts-restart"];
        BOOL drafts = draftsRestart || (argc >= 3 && [args[2] isEqualToString:@"--drafts"]);
        BOOL mongoAggregation = argc >= 3 && [args[2] isEqualToString:@"--mongo-aggregation"];
        BOOL mongo = mongoAggregation || (argc >= 3 && [args[2] isEqualToString:@"--mongo"]);
        NSString *keyEngine = argc >= 3 && [args[2] isEqualToString:@"--keys-redis"] ? @"redis"
            : argc >= 3 && [args[2] isEqualToString:@"--keys-valkey"] ? @"valkey" : nil;
        BOOL mongoEdit = argc >= 3 && [args[2] isEqualToString:@"--mongo-edit"];
        BOOL profileRestart = argc >= 3 && [args[2] isEqualToString:@"--mongo-profile-reopen"];
        BOOL mongoProfile = profileRestart || (argc >= 3 && [args[2] isEqualToString:@"--mongo-profile-create"]);
        BOOL keyProfileRestart = argc >= 3 && [args[2] isEqualToString:@"--key-profile-reopen"];
        BOOL keyProfile = keyProfileRestart || (argc >= 3 && [args[2] isEqualToString:@"--key-profile-create"]);
        BOOL mysqlProfileRestart = argc >= 3 && [args[2] isEqualToString:@"--mysql-profile-reopen"];
        BOOL mysqlCatalog = argc >= 3 && [args[2] isEqualToString:@"--mysql-catalog"];
        BOOL mysqlSql = argc >= 3 && [args[2] isEqualToString:@"--mysql-sql"];
        BOOL mysqlTable = argc >= 3 && [args[2] isEqualToString:@"--mysql-table"];
        BOOL mysqlProfile = mysqlTable || mysqlSql || mysqlCatalog || mysqlProfileRestart || (argc >= 3 && [args[2] isEqualToString:@"--mysql-profile-create"]);
        BOOL normalLaunch = mysqlProfile || inspect || mongoProfile || mongoEdit || keyProfile;
        NSUInteger option = (table || exporting || builder || parameters || estimate || history || drafts || mongo || mongoProfile || mongoEdit || keyEngine || keyProfile || mysqlProfile) ? 3 : 2;
        BOOL capture = args.count == option + 2 && [args[option] isEqualToString:@"--screenshot"];
        if (!inspect && args.count != option && !capture) {
            fprintf(stderr, "Usage: %s packaged-executable [--table|--export|--builder|--parameters|--estimate|--history|--drafts|--drafts-restart|--mongo|--mongo-aggregation|--mongo-profile-create|--mongo-profile-reopen|--mongo-edit|--keys-redis|--keys-valkey|--key-profile-create|--key-profile-reopen|--mysql-profile-create|--mysql-profile-reopen|--mysql-catalog|--mysql-sql|--mysql-table] [--screenshot /absolute/path.png]\n", argv[0]); return 2;
        }
        int code = 0;
        @try {
            step(normalLaunch ? @"Opening disconnected test package" : @"Opening the verified-TLS test package");
            launch(args[inspect ? 2 : 1], normalLaunch, table, builder, mongo, keyEngine);
            if (!mongo && !keyEngine) waitName(@"Find a command", nil, NO);
            if (inspect) dumpWindow();
            else if (table) exerciseTable(capture ? args.lastObject : nil);
            else if (exporting) exerciseExports(capture ? args.lastObject : nil);
            else if (builder) exerciseBuilder(capture ? args.lastObject : nil);
            else if (parameters) exerciseParameters(capture ? args.lastObject : nil);
            else if (estimate) exerciseEstimate(capture ? args.lastObject : nil);
            else if (history) exerciseHistory(capture ? args.lastObject : nil);
            else if (drafts) exerciseTemporaryDraft(draftsRestart, capture ? args.lastObject : nil);
            else if (mongoAggregation) exerciseMongoAggregation(capture ? args.lastObject : nil);
            else if (mysqlTable) exerciseMysqlTable(capture ? args.lastObject : nil);
            else if (mysqlSql) exerciseMysqlSql(capture ? args.lastObject : nil);
            else if (mysqlCatalog) exerciseMysqlCatalog(capture ? args.lastObject : nil);
            else if (mysqlProfile) exerciseMysqlProfile(mysqlProfileRestart, capture ? args.lastObject : nil);
            else if (keyProfile) exerciseKeyProfile(keyProfileRestart, capture ? args.lastObject : nil);
            else if (keyEngine) exerciseKeyBrowser(capture ? args.lastObject : nil);
            else if (mongo) exerciseMongo(capture ? args.lastObject : nil);
            else if (mongoProfile) exerciseMongoProfile(profileRestart, capture ? args.lastObject : nil);
            else if (mongoEdit) exerciseMongoEdit(capture ? args.lastObject : nil);
            else exercise(capture ? args.lastObject : nil);
        } @catch (NSException *error) {
            fprintf(stderr, "macOS workbench failed at %s: %s\n", stage.UTF8String, error.reason.UTF8String);
            if (!inSystemPicker && !mongo && !mongoProfile && !mongoEdit && !keyEngine && !keyProfile && !mysqlProfile) dumpWindow();
            code = 1;
        } @finally { closeProduct(); }
        return code;
    }
}
