// Included by the existing process-scoped macOS Accessibility driver.
static id estimateNode(id tree, NSString *nodeType, NSString *key, NSString *relation) {
    NSDictionary *env = NSProcessInfo.processInfo.environment;
    NSString *cost = env[[key stringByAppendingString:@"_COST"]];
    NSString *rows = env[[key stringByAppendingString:@"_ROWS"]];
    NSString *width = env[[key stringByAppendingString:@"_WIDTH"]];
    require(cost.length && rows.length && width.length, @"Expected independently read fixture metrics.");
    return await([nodeType stringByAppendingString:@" and its native PostgreSQL cost, rows and width"], ^id {
        return within(@[tree], ^BOOL(AXUIElementRef element) {
            for (NSString *label in names(element)) {
                if ([label hasPrefix:[nodeType stringByAppendingString:@", "]] &&
                    (!relation || [label containsString:relation]) &&
                    [label containsString:[@"total cost " stringByAppendingString:cost]] &&
                    [label containsString:[rows stringByAppendingString:@" estimated rows"]] &&
                    [label containsString:[width stringByAppendingString:@" bytes per row"]]) return YES;
            }
            return NO;
        }, YES).firstObject;
    });
}

static void exerciseEstimate(NSString *screenshotPath) {
    NSString *first = @"SELECT count(*)";
    NSString *second = @"FROM public.desktop_tls_sample WHERE sample_id=:sample::integer AND :trace::text IS NOT NULL;";
    NSString *outside = @"mac-estimate-unselected";
    NSString *marker = @"ds-mac-estimate-private";
    NSString *source = [@[first, second, [NSString stringWithFormat:@"SELECT '%@';", outside]] componentsJoinedByString:@"\n"];
    step(@"Running one reader SELECT and retaining its exact previous result");
    press(enabledButton(@"New SQL editor"));
    id editor = waitName(@"SQL editor query-1.sql", @"AXTextArea", YES);
    fill(editor, @"SELECT 'before-plan'::text AS previous_result, sample_id FROM public.desktop_tls_sample;");
    press(enabledButton(@"Run all"));
    completed(1);
    waitName(@"before-plan", @"AXStaticText", NO);
    waitName(@"74041", @"AXStaticText", NO);

    step(@"Reviewing exactly two selected lines with two parameter values");
    fill(editor, source);
    selectFirstStatements(editor, 2);
    press(enabledButton(@"Estimate"));
    waitName(@"Values required", nil, NO);
    focus(waitName(@"Value for :sample", @"AXTextArea", NO));
    insertLine(@"74041");
    focus(waitName(@"Value for :trace", @"AXTextArea", NO));
    insertLine(marker);
    waitName(@"2 of 2 supplied", nil, NO);
    press(enabledButton(@"Keep editing"));
    waitName(@"before-plan", @"AXStaticText", NO);
    press(enabledButton(@"Estimate"));
    waitName(@"2 of 2 supplied", nil, NO);
    press(enabledButton(@"Estimate statement"));

    step(@"Reading the packaged tree against PostgreSQL’s independent structural metrics");
    id tree = waitName(@"Estimated plan nodes", nil, NO);
    estimateNode(tree, @"Aggregate", @"DS_MAC_PLAN_ROOT", nil);
    estimateNode(tree, @"Seq Scan", @"DS_MAC_PLAN_SCAN", @"desktop_tls_sample");
    screenshot(screenshotPath);
    // WebKit can expose aria-haspopup=dialog as AXPopUpButton.
    press(waitName(@"Estimated statement", nil, NO));
    waitName(@"Close estimated statement", @"AXButton", NO);
    id original = waitName(@"Original estimated SQL", nil, NO);
    NSMutableArray *parts = [NSMutableArray array];
    within(@[original], ^BOOL(AXUIElementRef element) {
        for (NSString *label in names(element))
            if (label.length && ![parts containsObject:label]) [parts addObject:label];
        return NO;
    }, NO);
    NSString *captured = [parts componentsJoinedByString:@"\n"];
    require([captured containsString:first] && [captured containsString:second] &&
            ![captured containsString:outside] && ![captured containsString:marker],
            @"The source dialog did not preserve the selected SQL with its placeholders.");
    press(enabledButton(@"Close estimated statement"));
    press(waitName(@"Results", @"AXRadioButton", NO));
    waitName(@"before-plan", @"AXStaticText", NO);
    waitName(@"74041", @"AXStaticText", NO);

    step(@"Observing native SQLSTATE 22P02 and the same earlier result after the estimate fails");
    fill(editor, @"SELECT :plan_integer::integer;");
    press(enabledButton(@"Estimate"));
    focus(waitName(@"Value for :plan_integer", @"AXTextArea", NO));
    insertLine(@"ds-mac-estimate-invalid");
    press(enabledButton(@"Estimate statement"));
    waitName(@"SQLSTATE 22P02", @"AXStaticText", NO);
    press(waitName(@"Results", @"AXRadioButton", NO));
    waitName(@"before-plan", @"AXStaticText", NO);
    waitName(@"74041", @"AXStaticText", NO);
}
