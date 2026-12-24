#import <AppKit/AppKit.h>
#import <stdbool.h>

typedef void (*DSFinish)(void *, int, const uint8_t *, size_t);
typedef bool (*DSRecheck)(void);

static NSTextField *Label(NSString *text) {
    NSTextField *label = [NSTextField wrappingLabelWithString:text];
    label.lineBreakMode = NSLineBreakByCharWrapping;
    label.preferredMaxLayoutWidth = 420;
    return label;
}

@interface DSCredentialSheet : NSObject <NSTextFieldDelegate>
@property (weak) NSWindow *parent;
@property NSPanel *panel;
@property NSStackView *entry, *confirmation;
@property NSTextField *heading, *descriptionText, *fieldLabel, *status, *confirmEffect;
@property NSSecureTextField *field;
@property NSButton *device, *session, *retry, *back, *cancel, *primary;
@property BOOL saved, replacing, available, sessionChoice, confirming, checking, finished, apiKey;
@property void *context;
@property DSFinish finish;
@property DSRecheck recheck;
@end

@implementation DSCredentialSheet
- (NSStackView *)column {
    NSStackView *stack = [NSStackView stackViewWithViews:@[]];
    stack.orientation = NSUserInterfaceLayoutOrientationVertical;
    stack.alignment = NSLayoutAttributeLeading;
    stack.spacing = 7;
    return stack;
}
- (void)build:(NSString *)target {
    self.panel = [[NSPanel alloc] initWithContentRect:NSMakeRect(0, 0, 490, 520)
            styleMask:NSWindowStyleMaskTitled backing:NSBackingStoreBuffered defer:NO];
    self.panel.title = @"DataStratum";
    self.panel.releasedWhenClosed = NO;
    NSView *content = self.panel.contentView;
    NSStackView *stack = [self column];
    stack.spacing = 12;
    stack.translatesAutoresizingMaskIntoConstraints = NO;
    [content addSubview:stack];
    [NSLayoutConstraint activateConstraints:@[
        [stack.leadingAnchor constraintEqualToAnchor:content.leadingAnchor constant:24],
        [stack.trailingAnchor constraintEqualToAnchor:content.trailingAnchor constant:-24],
        [stack.topAnchor constraintEqualToAnchor:content.topAnchor constant:20],
        [stack.bottomAnchor constraintEqualToAnchor:content.bottomAnchor constant:-20],
        [stack.widthAnchor constraintEqualToConstant:440]]];
    self.heading = Label(@"");
    self.heading.font = [NSFont boldSystemFontOfSize:20];
    [stack addArrangedSubview:self.heading];
    self.descriptionText = Label(@"");
    [stack addArrangedSubview:self.descriptionText];
    NSTextField *summary = Label(target);
    summary.accessibilityLabel = target;
    [stack addArrangedSubview:summary];
    [summary.widthAnchor constraintEqualToAnchor:stack.widthAnchor].active = YES;
    self.entry = [self column];
    [stack addArrangedSubview:self.entry];
    [self.entry.widthAnchor constraintEqualToAnchor:stack.widthAnchor].active = YES;
    self.fieldLabel = Label(@"Database password");
    [self.entry addArrangedSubview:self.fieldLabel];
    self.field = [[NSSecureTextField alloc] initWithFrame:NSZeroRect];
    self.field.delegate = self;
    self.field.accessibilityHelp = target;
    self.field.target = self;
    self.field.action = @selector(accept:);
    ((NSSecureTextFieldCell *)self.field.cell).sendsActionOnEndEditing = NO;
    [self.entry addArrangedSubview:self.field];
    [self.field.widthAnchor constraintEqualToAnchor:self.entry.widthAnchor].active = YES;
    [self.entry addArrangedSubview:Label(@"Credential storage")];
    self.device = [NSButton radioButtonWithTitle:@"macOS Keychain" target:self action:@selector(selectDestination:)];
    self.session = [NSButton radioButtonWithTitle:@"This session only" target:self action:@selector(selectDestination:)];
    [self.entry addArrangedSubview:self.device];
    [self.entry addArrangedSubview:self.session];
    self.status = Label(@"");
    [self.entry addArrangedSubview:self.status];
    self.retry = [NSButton buttonWithTitle:@"Check storage again" target:self action:@selector(checkStore:)];
    [self.entry addArrangedSubview:self.retry];
    self.confirmation = [self column];
    [stack addArrangedSubview:self.confirmation];
    [self.confirmation addArrangedSubview:Label(@"Storage    macOS Keychain")];
    self.confirmEffect = Label(self.apiKey
        ? @"Replace the saved API key now. Turns already reviewed for this provider will need review again."
        : self.saved
        ? @"Replace the saved credential now. Affected sessions will need to reconnect. Credential-linked grants will need authorization again."
        : @"Replace when you save this profile. After saving, affected sessions will need to reconnect. Credential-linked grants will need authorization again.");
    [self.confirmation addArrangedSubview:self.confirmEffect];
    self.back = [NSButton buttonWithTitle:@"Back" target:self action:@selector(goBack:)];
    self.cancel = [NSButton buttonWithTitle:@"Cancel" target:self action:@selector(cancelEntry:)];
    self.cancel.keyEquivalent = @"\033";
    self.primary = [NSButton buttonWithTitle:@"Use credential" target:self action:@selector(accept:)];
    NSView *spacer = [[NSView alloc] init];
    [spacer setContentHuggingPriority:1 forOrientation:NSLayoutConstraintOrientationHorizontal];
    NSStackView *actions = [NSStackView stackViewWithViews:@[self.back, spacer, self.cancel, self.primary]];
    [stack addArrangedSubview:actions];
    [actions.widthAnchor constraintEqualToAnchor:stack.widthAnchor].active = YES;
    [self refresh];
    self.panel.initialFirstResponder = self.field;
}
- (void)refresh {
    BOOL rotate = self.replacing && !self.sessionChoice;
    if (self.apiKey) {
        self.heading.stringValue = self.confirming ? @"Replace this API key?" : rotate ? @"Replace saved API key" :
            self.replacing ? @"Use a session API key" : @"Save AI provider key";
        self.descriptionText.stringValue = self.confirming ? @"Confirm the provider and storage destination." :
            @"Enter the API key for the provider below. It is stored natively and never shown to the workbench.";
    } else {
    self.heading.stringValue = self.confirming ? @"Replace this credential?" : rotate ? @"Replace saved credential" :
        self.replacing ? @"Use a session credential" : self.saved ? @"Save database credential" : @"Enter database credential";
    self.descriptionText.stringValue = self.confirming ? @"Confirm the database account and storage destination." :
        @"Enter the database password for the target below.";
    }
    self.entry.hidden = self.confirming;
    self.confirmation.hidden = !self.confirming;
    self.back.hidden = !self.confirming;
    self.fieldLabel.stringValue = self.apiKey ? (rotate ? @"New API key" : @"API key")
        : rotate ? @"New database password" : @"Database password";
    self.field.accessibilityLabel = self.fieldLabel.stringValue;
    [(id)self.field.cell setAccessibilityLabel:self.fieldLabel.stringValue];
    self.device.state = !self.sessionChoice ? NSControlStateValueOn : NSControlStateValueOff;
    self.session.state = self.sessionChoice ? NSControlStateValueOn : NSControlStateValueOff;
    self.device.enabled = self.available;
    self.status.stringValue = self.sessionChoice ? (self.replacing ? @"Temporary override until DataStratum exits." : @"Cleared when DataStratum exits.") :
        !self.available ? @"macOS Keychain is unavailable or locked. Restore access and check again, or explicitly choose this session only." :
        self.saved ? @"Available to this user on this Mac after DataStratum restarts." : @"Stored in Keychain when you save this profile.";
    self.retry.hidden = self.available || self.sessionChoice;
    self.retry.enabled = !self.checking;
    self.primary.title = self.confirming ? (self.saved ? @"Replace credential" : @"Use replacement") :
        self.sessionChoice ? @"Use for this session" : rotate ? @"Review replacement" : self.saved ? @"Save credential" : @"Use credential";
    self.primary.enabled = (self.sessionChoice || self.available) && [self length] > 0;
    self.primary.keyEquivalent = self.confirming ? @"" : @"\r";
    self.panel.defaultButtonCell = (NSButtonCell *)(self.confirming ? self.cancel.cell : self.primary.cell);
    [self.panel recalculateKeyViewLoop];
    [self.panel.contentView layoutSubtreeIfNeeded];
    [self.panel setContentSize:self.panel.contentView.fittingSize];
}
- (NSUInteger)length {
    NSText *editor = self.field.currentEditor;
    return editor ? editor.string.length : self.field.stringValue.length;
}
- (void)controlTextDidChange:(NSNotification *)note {
    self.primary.enabled = [self length] > 0 && (self.available || self.sessionChoice);
}
- (void)selectDestination:(NSButton *)sender { self.sessionChoice = sender == self.session; [self refresh]; }
- (void)goBack:(id)sender {
    self.confirming = NO; [self refresh]; [self.panel makeFirstResponder:self.field];
}
- (void)checkStore:(id)sender {
    if (self.checking) return;
    self.checking = YES; self.retry.enabled = NO;
    dispatch_async(dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^{
        BOOL available = self.recheck();
        dispatch_async(dispatch_get_main_queue(), ^{
            if (self.finished) return;
            self.available = available;
            self.checking = NO; [self refresh];
            if (!available) self.status.stringValue = @"Keychain is still unavailable or locked. Restore access and check again, or choose this session only.";
        });
    });
}
- (void)accept:(id)sender {
    if (self.finished || !self.primary.enabled || (!self.available && !self.sessionChoice)) return;
    if (self.confirming && sender != self.primary) return;
    [self.panel makeFirstResponder:nil];
    if (!self.field.stringValue.length) return;
    if (self.replacing && !self.sessionChoice && !self.confirming) {
        self.confirming = YES; [self refresh]; [self.panel makeFirstResponder:self.cancel]; return;
    }
    [self.parent endSheet:self.panel returnCode:NSModalResponseOK];
}
- (void)cancelEntry:(id)sender { [self.parent endSheet:self.panel returnCode:NSModalResponseCancel]; }
- (void)complete:(NSModalResponse)response {
    if (self.finished) return;
    self.finished = YES;
    [[NSNotificationCenter defaultCenter] removeObserver:self];
    int choice = 0;
    NSMutableData *buffer = nil;
    NSUInteger used = 0;
    if (response == NSModalResponseOK) {
        NSString *value = self.field.stringValue;
        buffer = [NSMutableData dataWithLength:[value lengthOfBytesUsingEncoding:NSUTF8StringEncoding]];
        BOOL encoded = [value getBytes:buffer.mutableBytes maxLength:buffer.length usedLength:&used
            encoding:NSUTF8StringEncoding options:0 range:NSMakeRange(0, value.length) remainingRange:NULL];
        choice = encoded && used ? (self.sessionChoice ? 2 : 1) : -1;
    }
    [self.field abortEditing];
    self.field.stringValue = @"";
    self.finish(self.context, choice, buffer.bytes, used);
    if (buffer.length) memset_s(buffer.mutableBytes, buffer.length, 0, buffer.length);
}
@end

static bool present(void *owner, const char *target, bool saved, bool replacing, bool available,
                    bool session, bool apiKey, void *context, DSFinish finish, DSRecheck recheck) {
    NSWindow *parent = (__bridge NSWindow *)owner;
    if (![NSThread isMainThread] || !parent || parent.attachedSheet) return false;
    DSCredentialSheet *sheet = [[DSCredentialSheet alloc] init];
    sheet.parent = parent;
    sheet.apiKey = apiKey;
    sheet.saved = saved; sheet.replacing = replacing; sheet.available = available; sheet.sessionChoice = session;
    sheet.finish = finish; sheet.recheck = recheck; sheet.context = context;
    [sheet build:[NSString stringWithUTF8String:target]];
    [[NSNotificationCenter defaultCenter] addObserver:sheet selector:@selector(cancelEntry:)
        name:NSWindowWillCloseNotification object:parent];
    [parent beginSheet:sheet.panel completionHandler:^(NSModalResponse response) { [sheet complete:response]; }];
    [sheet.panel makeFirstResponder:sheet.field];
    return true;
}

bool ds_credential_sheet(void *owner, const char *target, bool saved, bool replacing, bool available,
                         bool session, void *context, DSFinish finish, DSRecheck recheck) {
    return present(owner, target, saved, replacing, available, session, false, context, finish, recheck);
}

bool ds_provider_key_sheet(void *owner, const char *target, bool replacing, bool available,
                           void *context, DSFinish finish, DSRecheck recheck) {
    return present(owner, target, true, replacing, available, false, true, context, finish, recheck);
}
