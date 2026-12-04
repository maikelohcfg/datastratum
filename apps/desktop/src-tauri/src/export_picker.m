#import <AppKit/AppKit.h>
#include <errno.h>
#include <sys/stat.h>
#import <UniformTypeIdentifiers/UniformTypeIdentifiers.h>

static bool ds_open_location(void *owner, NSString *title, NSString *message, NSString *extension, BOOL folder, void *ctx,
                         void (*finish)(void *, const char *)) {
    NSWindow *parent = (__bridge NSWindow *)owner;
    if (!parent || parent.attachedSheet) return false;
    NSOpenPanel *panel = [NSOpenPanel openPanel];
    panel.title = title;
    panel.message = message;
    panel.prompt = @"Open";
    panel.canChooseFiles = !folder;
    panel.canChooseDirectories = folder;
    panel.allowsMultipleSelection = NO;
    if (extension) {
        if (@available(macOS 11.0, *)) {
            UTType *type = [UTType typeWithFilenameExtension:extension];
            if (type) panel.allowedContentTypes = @[type];
        } else {
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
            panel.allowedFileTypes = @[extension];
#pragma clang diagnostic pop
        }
    }
    [panel beginSheetModalForWindow:parent completionHandler:^(NSModalResponse response) {
        finish(ctx, response == NSModalResponseOK ? panel.URL.fileSystemRepresentation : NULL);
    }];
    return true;
}

bool ds_workspace_folder(void *owner, void *ctx, void (*finish)(void *, const char *)) {
    return ds_open_location(owner, @"Open workspace folder", @"Select the folder containing datastratum.yaml.",
                            nil, YES, ctx, finish);
}

bool ds_profile_certificate(void *owner, void *ctx, void (*finish)(void *, const char *)) {
    return ds_open_location(owner, @"Choose CA certificate",
                        @"Choose the PEM certificate authority for this MongoDB connection.", nil, NO, ctx, finish);
}

bool ds_import_file(void *owner, const char *extension, void *ctx, void (*finish)(void *, const char *)) {
    NSString *suffix = [NSString stringWithUTF8String:extension];
    if (!suffix) return false;
    return ds_open_location(owner, @"Choose import file", @"Select the file to preview and map to this table.",
                        suffix, NO, ctx, finish);
}

bool ds_duckdb_file(void *owner, bool parquet, void *ctx, void (*finish)(void *, const char *)) {
    return ds_open_location(owner, parquet ? @"Choose Parquet file" : @"Choose DuckDB database",
                        parquet ? @"Choose one file for the temporary workspace." : @"Choose an existing database to open read-only.",
                        nil, NO, ctx, finish);
}

bool ds_schedule_folder(void *owner, void *ctx, void (*finish)(void *, const char *)) {
    return ds_open_location(owner, @"Choose schedule output folder", @"Select a private folder for snapshots and backups.", nil, YES, ctx, finish);
}

bool ds_codex_file(void *owner, void *ctx, void (*finish)(void *, const char *)) {
    return ds_open_location(owner, @"Choose Codex executable",
                            @"Choose the codex executable DataStratum should start. Its folder must not be writable by other users.",
                            nil, NO, ctx, finish);
}

bool ds_plugin_file(void *owner, void *ctx, void (*finish)(void *, const char *)) {
    return ds_open_location(owner, @"Choose formatter plugin", @"Select a DataStratum plugin package to review.", @"dsplugin", NO, ctx, finish);
}

@interface DSUnusedDatabaseName : NSObject <NSOpenSavePanelDelegate>
@end
@implementation DSUnusedDatabaseName
- (BOOL)panel:(id)sender validateURL:(NSURL *)url error:(NSError **)error {
    struct stat info;
    if (lstat(url.fileSystemRepresentation, &info) == -1 && errno == ENOENT) return YES;
    if (error) {
        *error = [NSError errorWithDomain:NSCocoaErrorDomain code:NSFileWriteFileExistsError
                                 userInfo:@{NSLocalizedDescriptionKey: @"Choose an unused filename."}];
    }
    return NO;
}
@end

bool ds_export_save(void *owner, const char *name, const char *extension, const char *title, bool plugin, void *ctx,
                    void (*finish)(void *, const char *)) {
    NSWindow *parent = (__bridge NSWindow *)owner;
    if (!parent || parent.attachedSheet) return false;
    NSSavePanel *panel = [NSSavePanel savePanel];
    DSUnusedDatabaseName *validator = plugin ? [DSUnusedDatabaseName new] : nil;
    panel.delegate = validator;
    panel.title = [NSString stringWithUTF8String:title];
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
        (void)validator;
        finish(ctx, response == NSModalResponseOK ? panel.URL.fileSystemRepresentation : NULL);
    }];
    return true;
}

bool ds_sqlite_file(void *owner, bool create, void *ctx, void (*finish)(void *, const char *)) {
    NSWindow *parent = (__bridge NSWindow *)owner;
    if (!parent || parent.attachedSheet) return false;
    NSSavePanel *panel;
    DSUnusedDatabaseName *validator = create ? [DSUnusedDatabaseName new] : nil;
    if (create) {
        panel = [NSSavePanel savePanel];
        panel.delegate = validator;
        panel.title = @"Choose new SQLite database location";
        panel.nameFieldStringValue = @"database.sqlite3";
        panel.message = @"Choose an unused filename. You can review the destination before creating the database.";
        panel.prompt = @"Choose location";
    } else {
        NSOpenPanel *open = [NSOpenPanel openPanel];
        open.canChooseFiles = YES;
        open.canChooseDirectories = NO;
        open.allowsMultipleSelection = NO;
        open.resolvesAliases = YES;
        panel = open;
        panel.title = @"Choose SQLite database";
        panel.prompt = @"Open";
    }
    [panel beginSheetModalForWindow:parent completionHandler:^(NSModalResponse response) {
        (void)validator; // The panel delegate is weak. Keep it until the sheet closes.
        finish(ctx, response == NSModalResponseOK ? panel.URL.fileSystemRepresentation : NULL);
    }];
    return true;
}

bool ds_backup_file(void *owner, void *ctx, void (*finish)(void *, const char *)) {
    NSWindow *parent = (__bridge NSWindow *)owner;
    if (!parent || parent.attachedSheet) return false;
    NSSavePanel *panel = [NSSavePanel savePanel];
    DSUnusedDatabaseName *validator = [DSUnusedDatabaseName new];
    panel.delegate = validator;
    panel.title = @"Choose backup archive";
    panel.nameFieldStringValue = @"database.dump";
    panel.message = @"Choose an unused filename for the PostgreSQL custom archive.";
    panel.prompt = @"Choose location";
    [panel beginSheetModalForWindow:parent completionHandler:^(NSModalResponse response) {
        (void)validator;
        finish(ctx, response == NSModalResponseOK ? panel.URL.fileSystemRepresentation : NULL);
    }];
    return true;
}
