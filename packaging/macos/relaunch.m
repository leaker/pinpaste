// Keep the old bundle until the new GPUI event loop acknowledges this exact version.
#import <AppKit/AppKit.h>
#include <stdio.h>
#include <signal.h>
#include <unistd.h>

static void waitTick(void) {
    [NSRunLoop.currentRunLoop runUntilDate:[NSDate dateWithTimeIntervalSinceNow:0.15]];
}

static NSRunningApplication *launch(NSURL *url, NSDictionary *environment) {
    NSWorkspaceOpenConfiguration *config = NSWorkspaceOpenConfiguration.configuration;
    config.createsNewApplicationInstance = YES;
    config.activates = NO;
    config.environment = environment;
    __block NSRunningApplication *running = nil;
    __block BOOL done = NO;
    [NSWorkspace.sharedWorkspace openApplicationAtURL:url configuration:config completionHandler:^(NSRunningApplication *app, NSError *error) {
        running = app;
        done = YES;
    }];
    for (int i = 0; i < 200 && !done; ++i) waitTick();
    return running;
}

int main(int argc, const char **argv) {
    @autoreleasepool {
        if (argc != 5) return 2;
        pid_t parent = atoi(argv[1]);
        NSString *target = @(argv[2]), *old = @(argv[3]), *version = @(argv[4]);
        NSString *stage = old.stringByDeletingLastPathComponent;
        if (parent <= 1 || ![stage.lastPathComponent hasPrefix:@".pinpaste-"] ||
            ![old.lastPathComponent isEqual:@"PinPaste.app"] ||
            ![stage.stringByDeletingLastPathComponent isEqual:target.stringByDeletingLastPathComponent] ||
            ![target.pathExtension isEqual:@"app"]) return 3;
        NSString *ready = [stage stringByAppendingPathComponent:@"ready"];
        NSURL *url = [NSURL fileURLWithPath:target];
        while (kill(parent, 0) == 0) usleep(150000);
        NSRunningApplication *app = launch(url,@{@"PINPASTE_UPDATE_READY":ready,@"PINPASTE_UPDATE_VERSION":version});
        for (int i = 0; i < 400 && app && !app.terminated; ++i) {
            NSString *ack = [NSString stringWithContentsOfFile:ready encoding:NSUTF8StringEncoding error:nil];
            if ([ack isEqual:version]) {
                [NSFileManager.defaultManager removeItemAtPath:old error:nil];
                [NSFileManager.defaultManager removeItemAtPath:ready error:nil];
                rmdir(stage.fileSystemRepresentation);
                return 0;
            }
            waitTick();
        }
        // Never force-kill an unresponsive process or delete an unconfirmed backup.
        if (app && !app.terminated) {
            [app terminate];
            for (int i=0; i<60 && !app.terminated; ++i) waitTick();
            if (!app.terminated) return 4;
        }
        if (renamex_np(target.fileSystemRepresentation,old.fileSystemRepresentation,RENAME_SWAP)) return 5;
        return launch(url,@{@"PINPASTE_UPDATE_FAILED":@"1", @"PINPASTE_FAILED_VERSION":version}) ? 0 : 6;
    }
}
