#include "bindings/bindings.h"

#import <UIKit/UIKit.h>
#import <UserNotifications/UserNotifications.h>
#import <AuthenticationServices/AuthenticationServices.h>
#import <objc/runtime.h>
#include <stdlib.h>

// Rust callbacks (implemented in src/lib.rs).
extern "C" void chalk_rust_on_url(const char *url);
extern "C" void chalk_rust_on_push_token(const char *token);
extern "C" void chalk_rust_on_push_failed(const char *error);

// ───────────────────────── open URLs ─────────────────────────

extern "C" void chalk_open_url(const char *url) {
    if (!url) return;
    NSString *string = [NSString stringWithUTF8String:url];
    if (!string) return;
    NSURL *nsurl = [NSURL URLWithString:string];
    if (!nsurl) return;
    dispatch_async(dispatch_get_main_queue(), ^{
        [[UIApplication sharedApplication] openURL:nsurl options:@{} completionHandler:nil];
    });
}

// ───────────────────────── device name ─────────────────────────

extern "C" char *chalk_device_name(void) {
    const char *name = UIDevice.currentDevice.name.UTF8String;
    return strdup(name ? name : "iPhone");
}

extern "C" void chalk_free_string(char *ptr) {
    if (ptr) free(ptr);
}

// ───────────────────────── in-app Vortice sign-in sheet ─────────────────────────

@interface ChalkAuthSession : NSObject <ASWebAuthenticationPresentationContextProviding>
@property (strong, nonatomic) ASWebAuthenticationSession *session;
@end

@implementation ChalkAuthSession
- (ASPresentationAnchor)presentationAnchorForWebAuthenticationSession:(ASWebAuthenticationSession *)session {
    for (UIScene *scene in UIApplication.sharedApplication.connectedScenes) {
        if (![scene isKindOfClass:[UIWindowScene class]]) continue;
        UIWindowScene *windowScene = (UIWindowScene *)scene;
        for (UIWindow *window in windowScene.windows) {
            if (window.isKeyWindow) return window;
        }
        if (windowScene.windows.firstObject) return windowScene.windows.firstObject;
    }
    return (ASPresentationAnchor)[[UIWindow alloc] init];
}
@end

static ChalkAuthSession *g_auth = nil;

extern "C" void chalk_start_webauth(const char *url) {
    if (!url) return;
    NSString *string = [NSString stringWithUTF8String:url];
    if (!string) return;
    NSURL *nsurl = [NSURL URLWithString:string];
    if (!nsurl) return;
    dispatch_async(dispatch_get_main_queue(), ^{
        g_auth = [ChalkAuthSession new];
        ASWebAuthenticationSession *session = [[ASWebAuthenticationSession alloc]
            initWithURL:nsurl
            callbackURLScheme:@"chalk"
            completionHandler:^(NSURL *callbackURL, NSError *error) {
                if (callbackURL) {
                    chalk_rust_on_url(callbackURL.absoluteString.UTF8String);
                } else if (error && error.code != ASWebAuthenticationSessionErrorCodeCanceledLogin) {
                    chalk_rust_on_url("chalk://auth?error=failed");
                } else {
                    chalk_rust_on_url("chalk://auth?error=cancelled");
                }
                g_auth = nil;
            }];
        session.presentationContextProvider = g_auth;
        session.prefersEphemeralWebBrowserSession = NO;
        g_auth.session = session;
        if (![session start]) {
            g_auth = nil;
            chalk_open_url(url);
        }
    });
}

// ───────────────────────── push notifications (APNs) ─────────────────────────

@interface ChalkNotificationDelegate : NSObject <UNUserNotificationCenterDelegate>
@end

@implementation ChalkNotificationDelegate
- (void)userNotificationCenter:(UNUserNotificationCenter *)center
       willPresentNotification:(UNNotification *)notification
         withCompletionHandler:(void (^)(UNNotificationPresentationOptions))completionHandler {
    completionHandler(UNNotificationPresentationOptionBanner | UNNotificationPresentationOptionSound | UNNotificationPresentationOptionList);
}
@end

static ChalkNotificationDelegate *g_notificationDelegate = nil;

static void chalk_did_register(id self, SEL _cmd, UIApplication *application, NSData *deviceToken) {
    const unsigned char *bytes = (const unsigned char *)deviceToken.bytes;
    NSMutableString *hex = [NSMutableString stringWithCapacity:deviceToken.length * 2];
    for (NSUInteger i = 0; i < deviceToken.length; i++) {
        [hex appendFormat:@"%02x", bytes[i]];
    }
    chalk_rust_on_push_token(hex.UTF8String);
}

static void chalk_did_fail(id self, SEL _cmd, UIApplication *application, NSError *error) {
    NSString *message = error.localizedDescription ?: @"Could not register for notifications.";
    chalk_rust_on_push_failed(message.UTF8String);
}

extern "C" void chalk_install_push(void) {
    dispatch_async(dispatch_get_main_queue(), ^{
        id<UIApplicationDelegate> delegate = UIApplication.sharedApplication.delegate;
        if (delegate) {
            Class cls = object_getClass(delegate);
            SEL registerSel = @selector(application:didRegisterForRemoteNotificationsWithDeviceToken:);
            if (!class_addMethod(cls, registerSel, (IMP)chalk_did_register, "v@:@@")) {
                Method existing = class_getInstanceMethod(cls, registerSel);
                if (existing) method_setImplementation(existing, (IMP)chalk_did_register);
            }
            SEL failSel = @selector(application:didFailToRegisterForRemoteNotificationsWithError:);
            if (!class_addMethod(cls, failSel, (IMP)chalk_did_fail, "v@:@@")) {
                Method existing = class_getInstanceMethod(cls, failSel);
                if (existing) method_setImplementation(existing, (IMP)chalk_did_fail);
            }
        }
        if (!g_notificationDelegate) {
            g_notificationDelegate = [ChalkNotificationDelegate new];
            UNUserNotificationCenter.currentNotificationCenter.delegate = g_notificationDelegate;
        }
    });
}

extern "C" void chalk_request_push(void) {
    UNUserNotificationCenter *center = UNUserNotificationCenter.currentNotificationCenter;
    [center requestAuthorizationWithOptions:(UNAuthorizationOptionAlert | UNAuthorizationOptionSound | UNAuthorizationOptionBadge)
                          completionHandler:^(BOOL granted, NSError *error) {
        if (granted) {
            dispatch_async(dispatch_get_main_queue(), ^{
                [UIApplication.sharedApplication registerForRemoteNotifications];
            });
        }
    }];
}

// ───────────────────────── share sheet for exports ─────────────────────────

static UIViewController *chalk_top_view_controller(void) {
    UIWindow *window = nil;
    for (UIScene *scene in UIApplication.sharedApplication.connectedScenes) {
        if (![scene isKindOfClass:[UIWindowScene class]]) continue;
        UIWindowScene *windowScene = (UIWindowScene *)scene;
        for (UIWindow *candidate in windowScene.windows) {
            if (candidate.isKeyWindow) { window = candidate; break; }
        }
        if (!window) window = windowScene.windows.firstObject;
        if (window) break;
    }
    UIViewController *controller = window.rootViewController;
    while (controller.presentedViewController) controller = controller.presentedViewController;
    return controller;
}

extern "C" void chalk_share_file(const char *path) {
    if (!path) return;
    NSString *string = [NSString stringWithUTF8String:path];
    if (!string) return;
    dispatch_async(dispatch_get_main_queue(), ^{
        UIViewController *controller = chalk_top_view_controller();
        if (!controller) return;
        NSURL *file = [NSURL fileURLWithPath:string];
        UIActivityViewController *share = [[UIActivityViewController alloc] initWithActivityItems:@[file] applicationActivities:nil];
        if (share.popoverPresentationController) {
            share.popoverPresentationController.sourceView = controller.view;
            share.popoverPresentationController.sourceRect = CGRectMake(controller.view.bounds.size.width / 2, controller.view.bounds.size.height / 2, 1, 1);
        }
        [controller presentViewController:share animated:YES completion:nil];
    });
}

int main(int argc, char * argv[]) {
    ffi::start_app();
    return 0;
}
