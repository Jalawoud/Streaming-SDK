#import <Foundation/Foundation.h>
#import <UserNotifications/UserNotifications.h>
#import <dispatch/dispatch.h>
#include <stdlib.h>
#include <stdbool.h>

// Own only this instance's requests. Never reconstruct an action after relaunch.
@interface StreamingNoticeOwner : NSObject <UNUserNotificationCenterDelegate>
@property(strong) UNUserNotificationCenter *center;
@property(strong) NSSet *original;
@property(strong) NSMutableDictionary<NSString *, UNNotificationCategory *> *categories;
@property(strong) NSMutableArray<NSArray *> *events;
@property(strong) NSString *prefix;
@end

@implementation StreamingNoticeOwner
- (NSString *)key:(uint64_t)number {
    return [self.prefix stringByAppendingString:@(number).stringValue];
}
- (void)updateCategories {
    [self.center setNotificationCategories:[self.original setByAddingObjectsFromArray:self.categories.allValues]];
}
- (void)enqueue:(NSString *)key action:(NSInteger)action text:(NSString *)text {
    @synchronized (self) {
        if (!self.categories[key] || self.events.count >= 64) return;
        NSString *number = [key substringFromIndex:self.prefix.length];
        [self.events addObject:@[number, @(action), text ?: @""]];
    }
}
- (void)userNotificationCenter:(UNUserNotificationCenter *)center
       willPresentNotification:(UNNotification *)notification
         withCompletionHandler:(void (^)(UNNotificationPresentationOptions))done {
    done(UNNotificationPresentationOptionBanner | UNNotificationPresentationOptionList);
}
- (void)userNotificationCenter:(UNUserNotificationCenter *)center
 didReceiveNotificationResponse:(UNNotificationResponse *)response
          withCompletionHandler:(void (^)(void))done {
    NSString *key = response.notification.request.identifier;
    NSString *action = response.actionIdentifier;
    if ([action isEqual:UNNotificationDefaultActionIdentifier]) {
        [self enqueue:key action:-2 text:nil];
    } else if ([action isEqual:UNNotificationDismissActionIdentifier]) {
        [self enqueue:key action:-3 text:nil];
    } else if ([action isEqual:@"reply"] && [response isKindOfClass:UNTextInputNotificationResponse.class]) {
        NSString *text = ((UNTextInputNotificationResponse *)response).userText;
        if ([text lengthOfBytesUsingEncoding:NSUTF8StringEncoding] <= 1024 &&
            [text rangeOfCharacterFromSet:NSCharacterSet.controlCharacterSet].location == NSNotFound)
            [self enqueue:key action:-1 text:text];
    } else if ([@[@"0", @"1", @"2"] containsObject:action]) {
        [self enqueue:key action:action.integerValue text:nil];
    }
    done();
}
@end

void *streaming_notices_open(void) {
    @autoreleasepool {
        // currentNotificationCenter raises outside an application bundle.
        NSBundle *bundle = NSBundle.mainBundle;
        if (!bundle.bundleIdentifier || ![bundle.bundlePath.pathExtension isEqual:@"app"]) return NULL;
        UNUserNotificationCenter *center = UNUserNotificationCenter.currentNotificationCenter;
        StreamingNoticeOwner *owner = [StreamingNoticeOwner new];
        owner.center = center;
        owner.categories = [NSMutableDictionary new];
        owner.events = [NSMutableArray new];
        owner.prefix = [NSUUID.UUID.UUIDString stringByAppendingString:@"."];
        dispatch_semaphore_t loaded = dispatch_semaphore_create(0);
        [center getNotificationCategoriesWithCompletionHandler:^(NSSet *categories) {
            owner.original = categories;
            dispatch_semaphore_signal(loaded);
        }];
        if (dispatch_semaphore_wait(loaded, dispatch_time(DISPATCH_TIME_NOW, 2 * NSEC_PER_SEC))) return NULL;
        @synchronized (center) {
            if (center.delegate) return NULL;
            center.delegate = owner;
        }
        return (__bridge_retained void *)owner;
    }
}

bool streaming_notices_post(void *context, uint64_t number, const char *const *s, size_t n) {
    @autoreleasepool {
        StreamingNoticeOwner *owner = (__bridge StreamingNoticeOwner *)context;
        if (owner.center.delegate != owner) return false;
        NSString *key = [owner key:number];
        UNMutableNotificationContent *content = [UNMutableNotificationContent new];
        content.title = @(s[0]);
        content.body = @(s[1]);
        content.categoryIdentifier = key;
        NSMutableArray *actions = [NSMutableArray new];
        if (*s[2]) {
            [actions addObject:[UNTextInputNotificationAction actionWithIdentifier:@"reply" title:@(s[3])
                options:UNNotificationActionOptionAuthenticationRequired textInputButtonTitle:@(s[3])
                textInputPlaceholder:@(s[2])]];
        }
        for (size_t i = 0; i < n; ++i) {
            [actions addObject:[UNNotificationAction actionWithIdentifier:@(i).stringValue title:@(s[4+i])
                options:UNNotificationActionOptionAuthenticationRequired]];
        }
        UNNotificationCategory *category = [UNNotificationCategory categoryWithIdentifier:key actions:actions
            intentIdentifiers:@[] options:UNNotificationCategoryOptionCustomDismissAction];
        @synchronized (owner) {
            owner.categories[key] = category;
            [owner updateCategories];
        }
        UNNotificationRequest *request = [UNNotificationRequest requestWithIdentifier:key content:content trigger:nil];
        [owner.center requestAuthorizationWithOptions:UNAuthorizationOptionAlert completionHandler:^(BOOL allowed, NSError *error) {
            @synchronized (owner) {
                if (!owner.categories[key]) return;
                if (!allowed || error) { [owner enqueue:key action:-3 text:nil]; return; }
                [owner.center addNotificationRequest:request withCompletionHandler:^(NSError *failure) {
                    @synchronized (owner) {
                        if (failure) [owner enqueue:key action:-3 text:nil];
                        if (!owner.categories[key]) [owner.center removeDeliveredNotificationsWithIdentifiers:@[key]];
                    }
                }];
            }
        }];
        return true;
    }
}

int32_t streaming_notices_poll(void *context, uint64_t *number, uint8_t *text, size_t size) {
    @autoreleasepool {
        StreamingNoticeOwner *owner = (__bridge StreamingNoticeOwner *)context;
        @synchronized (owner) {
            NSArray *event = owner.events.firstObject;
            if (!event) return -4;
            [owner.events removeObjectAtIndex:0];
            *number = strtoull([event[0] UTF8String], NULL, 10);
            if (![event[2] getCString:(char *)text maxLength:size encoding:NSUTF8StringEncoding]) return -4;
            return [event[1] intValue];
        }
    }
}

void streaming_notices_close(void *context, uint64_t number) {
    @autoreleasepool {
        StreamingNoticeOwner *owner = (__bridge StreamingNoticeOwner *)context;
        NSString *key = [owner key:number];
        @synchronized (owner) {
            [owner.categories removeObjectForKey:key];
            if (owner.center.delegate == owner) [owner updateCategories];
            [owner.center removePendingNotificationRequestsWithIdentifiers:@[key]];
            [owner.center removeDeliveredNotificationsWithIdentifiers:@[key]];
        }
    }
}

void streaming_notices_release(void *context) {
    @autoreleasepool {
        StreamingNoticeOwner *owner = (__bridge_transfer StreamingNoticeOwner *)context;
        @synchronized (owner.center) {
            if (owner.center.delegate == owner) owner.center.delegate = nil;
        }
    }
}
