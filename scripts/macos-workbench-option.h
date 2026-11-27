static void chooseWorkbenchOption(NSString *label, NSString *optionName) {
    press(waitName(label, @"AXPopUpButton", NO));
    press(waitName(optionName, @"AXMenuItem", NO));
    await(@"selected workbench option", ^id {
        id control = lookup(label, @"AXPopUpButton", NO);
        if (!control || lookup(optionName, @"AXMenuItem", NO)) return nil;
        NSString *selected = string(attribute((__bridge AXUIElementRef)control, kAXValueAttribute));
        return [selected isEqualToString:optionName] ? @YES : nil;
    });
    // AppKit finishes dismissing the options popup after AX reports the new value.
    nap(.45);
}
