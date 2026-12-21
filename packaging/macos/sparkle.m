// Loaded only from a direct-distribution bundle. All Sparkle calls run on AppKit's main queue.
#import <AppKit/AppKit.h>
#import <Sparkle/Sparkle.h>

typedef void (*Notify)(int, const char *);
enum { Available = 1, Ready, Manual, Clear, Installed, Failed };
static NSString *const PendingBuild = @"PinPasteSparklePendingBuild";

// Reuse Sparkle's UI. Only skip its second confirmation if the user
// explicitly chose Install in this session. The relaunch delegate still gates it.
@interface PinPasteDriver : SPUStandardUserDriver
@property(nonatomic) BOOL choseInstall;
@end

@implementation PinPasteDriver
- (void)showUpdateFoundWithAppcastItem:(SUAppcastItem *)item state:(SPUUserUpdateState *)state
                                 reply:(void (^)(SPUUserUpdateChoice))reply {
    self.choseInstall = NO;
    __weak PinPasteDriver *driver = self;
    [super showUpdateFoundWithAppcastItem:item state:state reply:^(SPUUserUpdateChoice choice) {
        driver.choseInstall = choice == SPUUserUpdateChoiceInstall;
        reply(choice);
    }];
}
- (void)showReadyToInstallAndRelaunch:(void (^)(SPUUserUpdateChoice))reply {
    if (self.choseInstall) {
        self.choseInstall = NO;
        reply(SPUUserUpdateChoiceInstall);
    } else {
        [super showReadyToInstallAndRelaunch:reply];
    }
}
@end

@interface PinPasteUpdater : NSObject <SPUUpdaterDelegate, SPUStandardUserDriverDelegate>
@property(nonatomic, strong) SPUUpdater *updater;
@property(nonatomic) Notify notify;
@property(nonatomic, copy) dispatch_block_t resume;
@property(nonatomic, copy) NSString *stagedVersion;
@property(nonatomic) BOOL queued;
@property(nonatomic) BOOL approved;
@property(nonatomic) BOOL requested;
@end

@implementation PinPasteUpdater
- (BOOL)supportsGentleScheduledUpdateReminders { return YES; }
- (BOOL)standardUserDriverShouldHandleShowingScheduledUpdate:(SUAppcastItem *)item
                                        andInImmediateFocus:(BOOL)focus {
    return self.requested || self.queued;
}
- (void)standardUserDriverWillHandleShowingUpdate:(BOOL)show forUpdate:(SUAppcastItem *)item
                                           state:(SPUUserUpdateState *)state {
    if (self.queued && show) {
        self.queued = NO;
        self.requested = YES;
        [NSApp activateIgnoringOtherApps:YES];
    }
    if (!show) self.notify(Available, item.displayVersionString.UTF8String);
}
- (void)standardUserDriverWillShowModalAlert {
    if (self.requested) [NSApp activateIgnoringOtherApps:YES];
}
- (void)updater:(SPUUpdater *)updater willInstallUpdate:(SUAppcastItem *)item {
    [NSUserDefaults.standardUserDefaults setObject:item.versionString forKey:PendingBuild];
}
- (BOOL)updater:(SPUUpdater *)updater willInstallUpdateOnQuit:(SUAppcastItem *)item
                     immediateInstallationBlock:(void (^)(void))handler {
    [self updater:updater willInstallUpdate:item];
    self.resume = handler;
    self.stagedVersion = item.displayVersionString;
    [self drainQueue];
    self.notify(Ready, item.displayVersionString.UTF8String);
    return YES;
}
- (BOOL)updater:(SPUUpdater *)updater shouldPostponeRelaunchForUpdate:(SUAppcastItem *)item
                                            untilInvokingBlock:(void (^)(void))handler {
    if (self.approved) return NO;
    self.resume = handler;
    self.notify(Manual, item.displayVersionString.UTF8String);
    return YES;
}
- (void)updater:(SPUUpdater *)updater didFinishUpdateCycleForUpdateCheck:(SPUUpdateCheck)check
          error:(NSError *)error {
    self.requested = NO;
    self.approved = NO;
    self.resume = nil;
    self.stagedVersion = nil;
    self.notify(Clear, NULL);
    [self drainQueue];
}
- (void)drainQueue {
    if (!self.queued) return;
    self.queued = NO;
    dispatch_async(dispatch_get_main_queue(), ^{ [self check]; });
}
- (void)check {
    [NSApp activateIgnoringOtherApps:YES];
    if (self.resume && self.stagedVersion) {
        // Taking ownership of a silent install stalls Sparkle's scheduler. A
        // manual check in this interval must not count as consent to restart.
        NSBundle *bundle = [NSBundle bundleForClass:SPUUpdater.class];
        NSAlert *alert = [NSAlert new];
        alert.messageText = [NSString stringWithFormat:@"PinPaste %@", self.stagedVersion];
        alert.informativeText = [bundle localizedStringForKey:@"Ready to Install" value:nil table:@"Sparkle"];
        [alert addButtonWithTitle:[bundle localizedStringForKey:@"Install and Relaunch" value:nil table:@"Sparkle"]];
        [alert addButtonWithTitle:[bundle localizedStringForKey:@"Cancel" value:nil table:@"Sparkle"]];
        if ([alert runModal] == NSAlertFirstButtonReturn && self.resume) self.notify(Manual, NULL);
    } else if (self.updater.canCheckForUpdates) {
        self.requested = YES;
        [self.updater checkForUpdates];
    } else if (self.updater.sessionInProgress) {
        self.queued = YES;
    } else {
        self.notify(Failed, NULL);
    }
}
@end

static PinPasteUpdater *bridge;

// ABI shared with crates/pinpaste-platform/src/sparkle.rs.
int pinpaste_sparkle(int command, int flags, Notify notify) {
    if (!NSThread.isMainThread) return 0;
    if (command == 0) {
        if (bridge) return 0;
        NSBundle *bundle = NSBundle.mainBundle;
        bridge = [PinPasteUpdater new];
        bridge.notify = notify;
        SPUStandardUserDriver *driver = [[PinPasteDriver alloc] initWithHostBundle:bundle delegate:bridge];
        bridge.updater = [[SPUUpdater alloc] initWithHostBundle:bundle applicationBundle:bundle
                                                  userDriver:driver delegate:bridge];
        NSError *error = nil;
        if (![bridge.updater startUpdater:&error]) {
            NSLog(@"PinPaste Sparkle startup failed: %@", error.localizedDescription);
            bridge = nil;
            return 0;
        }
        NSUserDefaults *defaults = NSUserDefaults.standardUserDefaults;
        if ([[defaults stringForKey:PendingBuild] isEqual:[bundle objectForInfoDictionaryKey:@"CFBundleVersion"]])
            notify(Installed, NULL);
        [defaults removeObjectForKey:PendingBuild];
    }
    if (!bridge) return 0;
    switch (command) {
        case 0: case 1:
            bridge.updater.automaticallyChecksForUpdates = (flags & 1) != 0;
            bridge.updater.automaticallyDownloadsUpdates = (flags & 3) == 3;
            break;
        case 2:
            dispatch_async(dispatch_get_main_queue(), ^{ [bridge check]; });
            break;
        case 3: {
            if (!bridge.resume) return 0;
            dispatch_block_t install = bridge.resume;
            bridge.resume = nil;
            bridge.approved = YES;
            dispatch_async(dispatch_get_main_queue(), install);
            break;
        }
        default: return 0;
    }
    return 1;
}
