#import <AppKit/AppKit.h>
#import <UniformTypeIdentifiers/UniformTypeIdentifiers.h>

bool ds_profile_certificate(void *owner, void *ctx, void (*finish)(void *, const char *)) {
    NSWindow *parent = (__bridge NSWindow *)owner;
    if (!parent || parent.attachedSheet) return false;
    NSOpenPanel *panel = [NSOpenPanel openPanel];
    panel.title = @"Choose CA certificate";
    panel.message = @"Choose the PEM certificate authority for this MongoDB connection.";
    panel.prompt = @"Open";
    panel.canChooseFiles = YES;
    panel.canChooseDirectories = NO;
    panel.allowsMultipleSelection = NO;
    [panel beginSheetModalForWindow:parent completionHandler:^(NSModalResponse response) {
        finish(ctx, response == NSModalResponseOK ? panel.URL.fileSystemRepresentation : NULL);
    }];
    return true;
}

bool ds_export_save(void *owner, const char *name, const char *extension, void *ctx,
                    void (*finish)(void *, const char *)) {
    NSWindow *parent = (__bridge NSWindow *)owner;
    if (!parent || parent.attachedSheet) return false;
    NSSavePanel *panel = [NSSavePanel savePanel];
    panel.title = @"Export table";
    panel.nameFieldStringValue = [NSString stringWithUTF8String:name];
    NSString *suffix = [NSString stringWithUTF8String:extension];
    if (@available(macOS 11.0, *)) {
        UTType *type = [UTType typeWithFilenameExtension:suffix];
        if (type) panel.allowedContentTypes = @[type];
    } else {
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
        panel.allowedFileTypes = @[suffix];
#pragma clang diagnostic pop
    }
    panel.allowsOtherFileTypes = NO;
    panel.extensionHidden = NO;
    panel.canCreateDirectories = YES;
    [panel beginSheetModalForWindow:parent completionHandler:^(NSModalResponse response) {
        finish(ctx, response == NSModalResponseOK ? panel.URL.fileSystemRepresentation : NULL);
    }];
    return true;
}
