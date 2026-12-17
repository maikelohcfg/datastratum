// AppKit control test for the quit guard. It opens no window. On macOS,
// `cargo test -p datastratum-desktop` compiles and runs it
// (the_quit_guard_cancels_terminate_while_work_is_held). By hand:
// xcrun clang -fobjc-arc -Wall -Werror -framework AppKit quit_guard.m -o quit-guard && ./quit-guard
#import "../quit_guard.m"
#include <stdio.h>
#include <stdlib.h>

@interface PlainDelegate : NSResponder <NSApplicationDelegate>
@end
@implementation PlainDelegate
@end

static int checks;
static bool hold;
static bool held(void) { checks++; return hold; }

int main(void) {
    @autoreleasepool {
        NSApplication *app = [NSApplication sharedApplication];
        PlainDelegate *delegate = [PlainDelegate new];
        app.delegate = delegate;
        NSCAssert(![delegate respondsToSelector:@selector(applicationShouldTerminate:)], @"starts without the question");
        NSCAssert(ds_guard_quit(held), @"the guard is added");
        NSCAssert(!ds_guard_quit(held), @"an existing answer is never replaced");
        hold = true;
        NSCAssert([delegate applicationShouldTerminate:app] == NSTerminateCancel, @"held work cancels");
        // The real terminate: path, as Cmd+Q, Dock > Quit and logout use it.
        [app terminate:nil];
        NSCAssert(checks == 2, @"terminate: asked the close checks and returned");
        hold = false;
        NSCAssert([delegate applicationShouldTerminate:app] == NSTerminateNow, @"nothing held terminates");
        atexit_b(^{
            if (checks != 4) _exit(1);
            printf("Quit guard checks passed.\n");
        });
        [app terminate:nil];
        fprintf(stderr, "terminate: returned with nothing held\n");
        return 1;
    }
}
