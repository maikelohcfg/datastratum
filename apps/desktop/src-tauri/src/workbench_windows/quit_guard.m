#import <AppKit/AppKit.h>
#import <objc/runtime.h>

// Cmd+Q, the application menu's Quit, Dock > Quit and logout all ask the
// application delegate before terminating. The windowing library's delegate
// does not implement that question, so AppKit would terminate at once. This
// adds it and asks DataStratum's own close checks first.
static bool (*ds_quit_held)(void);

static NSApplicationTerminateReply ds_should_terminate(id self, SEL command, NSApplication *sender) {
    (void)self;
    (void)command;
    (void)sender;
    // A held quit has already shown its question. Approving it quits again
    // through the normal application exit.
    return ds_quit_held && ds_quit_held() ? NSTerminateCancel : NSTerminateNow;
}

bool ds_guard_quit(bool (*held)(void)) {
    id delegate = NSApp.delegate;
    if (!delegate || !held) return false;
    Class type = object_getClass(delegate);
    if (class_getInstanceMethod(type, @selector(applicationShouldTerminate:))) return false;
    ds_quit_held = held;
    return class_addMethod(type, @selector(applicationShouldTerminate:), (IMP)ds_should_terminate, "Q@:@");
}
