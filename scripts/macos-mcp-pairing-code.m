// Read only the spawned fixture bridge's native challenge. The caller consumes stdout privately.
#import <Cocoa/Cocoa.h>
#import <ApplicationServices/ApplicationServices.h>
static id attr(AXUIElementRef element, CFStringRef name) {
    CFTypeRef value = NULL;
    if (AXUIElementCopyAttributeValue(element, name, &value) != kAXErrorSuccess) return nil;
    return CFBridgingRelease(value);
}
// Without Accessibility: whether PID has an on-screen window and is the active app.
static int window_state(pid_t pid) {
    NSArray *windows = CFBridgingRelease(CGWindowListCopyWindowInfo(
        kCGWindowListOptionOnScreenOnly | kCGWindowListExcludeDesktopElements, kCGNullWindowID));
    BOOL visible = NO;
    for (NSDictionary *window in windows) {
        if ([window[(__bridge NSString *)kCGWindowOwnerPID] intValue] == pid) visible = YES;
    }
    NSRunningApplication *owner = [NSRunningApplication runningApplicationWithProcessIdentifier:pid];
    puts(visible ? "visible" : "hidden");
    puts(owner.active ? "active" : "inactive");
    return 0;
}
int main(int argc, const char *argv[]) {
    @autoreleasepool {
        if (argc == 3 && strcmp(argv[1], "--window") == 0 && atoi(argv[2]) > 1) return window_state(atoi(argv[2]));
        if (argc != 2 || !AXIsProcessTrusted() || atoi(argv[1]) <= 1) return 1;
        id application = CFBridgingRelease(AXUIElementCreateApplication(atoi(argv[1])));
        AXUIElementSetAttributeValue((__bridge AXUIElementRef)application, CFSTR("AXEnhancedUserInterface"), kCFBooleanTrue);
        AXUIElementSetAttributeValue((__bridge AXUIElementRef)application, CFSTR("AXManualAccessibility"), kCFBooleanTrue);
        NSArray *windows = attr((__bridge AXUIElementRef)application, kAXWindowsAttribute);
        for (id window in windows) {
            NSMutableArray *nodes = [NSMutableArray arrayWithObject:window];
            NSMutableArray *strings = [NSMutableArray array];
            for (NSUInteger i = 0; i < nodes.count && i < 128; i++) {
                AXUIElementRef node = (__bridge AXUIElementRef)nodes[i];
                for (NSString *name in @[(__bridge NSString *)kAXValueAttribute,
                        (__bridge NSString *)kAXTitleAttribute, (__bridge NSString *)kAXDescriptionAttribute]) {
                    id value = attr(node, (__bridge CFStringRef)name);
                    if ([value isKindOfClass:NSString.class]) [strings addObject:value];
                }
                [nodes addObjectsFromArray:attr(node, kAXChildrenAttribute) ?: @[]];
            }
            NSString *text = [strings componentsJoinedByString:@"\n"];
            if (![text containsString:@"Enter this code in DataStratum"]) continue;
            NSRange match = [text rangeOfString:@"(?<![0-9])[0-9]{6}(?![0-9])"
                                          options:NSRegularExpressionSearch];
            if (match.location != NSNotFound) {
                puts([text substringWithRange:match].UTF8String);
                // Second line: whether the window's process took focus.
                NSRunningApplication *owner =
                    [NSRunningApplication runningApplicationWithProcessIdentifier:atoi(argv[1])];
                puts(owner.active ? "active" : "inactive");
                return 0;
            }
        }
        return 1;
    }
}
