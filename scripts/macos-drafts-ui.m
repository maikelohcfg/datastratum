static void exerciseTemporaryDraft(BOOL restarted, NSString *screenshotPath) {
    step(@"Inspecting private drafts on the TLS environment launcher");
    press(waitName(@"Queries", nil, NO));
    press(enabledButton(@"Private drafts"));
    waitName(@"Private drafts need a saved profile", nil, NO);
    waitName(@"This environment-launched connection can use temporary SQL editors.", nil, YES);
    press(enabledButton(@"New SQL editor"));
    id editor = waitName(@"SQL editor query-1.sql", @"AXTextArea", YES);
    waitName(@"Temporary editor · a saved profile is required to keep a draft.", nil, NO);
    require(!lookup(@"Keep draft on this device…", @"AXButton", NO),
            @"An environment-launched editor offered to keep the source.");
    require(selectedSource(editor).length == 0, @"The new temporary SQL editor was not empty.");
    if (restarted) {
        step(@"Confirmed a fresh temporary editor after application restart");
        return;
    }
    step(@"Running a fixture query in the temporary SQL editor");
    fill(editor, @"SELECT sample_id FROM public.desktop_tls_sample;");
    press(enabledButton(@"Run all"));
    completed(1);
    waitName(@"74041", @"AXStaticText", NO);
    step(@"Leaving an unfinished edit in the temporary editor");
    fill(editor, @"SELECT 'mac-private-draft-transient-only' AS");
    waitName(@"Temporary editor · a saved profile is required to keep a draft.", nil, NO);
    screenshot(screenshotPath);
}
