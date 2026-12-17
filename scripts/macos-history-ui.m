static void exerciseHistory(NSString *screenshotPath) {
    step(@"Enabling local query history for the current fixture connection");
    press(waitName(@"SQL", nil, NO));
    press(waitName(@"Query history", @"AXButton", NO));
    press(waitName(@"Set up recording…", nil, NO));
    waitName(@"Set up query history", nil, NO);
    press(waitName(@"Turn on recording", nil, NO));
    waitName(@"History settings", nil, NO);

    step(@"Recording one PostgreSQL statement with an authored parameter and a private literal");
    press(enabledButton(@"New SQL editor"));
    id editor = waitName(@"SQL editor query-1.sql", @"AXTextArea", YES);
    fill(editor, @"SELECT sample_id, upper(:sample::text) AS confirmation FROM public.desktop_tls_sample WHERE 'ds-history-private'::text IS NOT NULL /* ds-history-comment */;");
    press(enabledButton(@"Run all"));
    focus(waitName(@"Value for :sample", @"AXTextArea", NO));
    insertLine(@"ds-history-bound-a775");
    press(await(@"Run statement in Parameters", ^id {
        for (id panel in matches(^BOOL(AXUIElementRef e) {
            return ![role(e) isEqualToString:@"AXButton"] && named(e, @"Parameters", NO);
        }, YES)) {
            id run = within(@[panel], ^BOOL(AXUIElementRef e) {
                return [role(e) isEqualToString:@"AXButton"] && named(e, @"Run statement", NO)
                    && [attribute(e, kAXEnabledAttribute) boolValue];
            }, YES).firstObject;
            if (run) return run;
        }
        return nil;
    }));
    completed(1);
    waitName(@"74041", @"AXStaticText", NO);
    waitName(@"DS-HISTORY-BOUND-A775", @"AXStaticText", NO);

    step(@"Reviewing the saved template and its statement outcome");
    press(waitName(@"Query history", @"AXRadioButton", NO));
    id list = waitName(@"History entries", nil, NO);
    id receipt = await(@"completed SELECT in query history", ^id {
        return within(@[list], ^BOOL(AXUIElementRef e) {
            for (NSString *label in names(e))
                if ([label hasPrefix:@"SELECT"] && [label containsString:@"Completed"]) return YES;
            return NO;
        }, YES).firstObject;
    });
    press(receipt);
    waitName(@"Saved SQL template", nil, NO);
    screenshot(screenshotPath);
    press(waitName(@"Open as SQL draft", nil, NO));
    id newEditor = waitName(@"SQL editor query-2.sql", @"AXTextArea", YES);
    NSString *draft = selectedSource(newEditor);
    require([draft containsString:@"public.desktop_tls_sample"] && [draft containsString:@":sample"] &&
            [draft containsString:@":history_value_1"] && ![draft containsString:@"ds-history-bound-a775"] &&
            ![draft containsString:@"ds-history-private"] && ![draft containsString:@"ds-history-comment"],
            @"The reopened draft did not contain the projected SQL and empty placeholder keys.");
    press(enabledButton(@"Run all"));
    waitName(@"0 of 2 supplied", nil, NO);
    press(enabledButton(@"Keep editing"));
    // Leave the recorded template for independent, read-only file verification.
}
