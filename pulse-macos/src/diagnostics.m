// Worker-thread only. Return bounded, whitelisted metadata, never arguments.
#import <Foundation/Foundation.h>
#import <IOKit/IOKitLib.h>
#import <Security/Security.h>
#import <CoreServices/CoreServices.h>

int pulse_gpu(void) {
    @autoreleasepool {
        io_iterator_t it;
        if (IOServiceGetMatchingServices(kIOMainPortDefault, IOServiceMatching("IOAccelerator"), &it)) return -1;
        int result = -1;
        io_service_t gpu;
        while ((gpu = IOIteratorNext(it))) {
            id stats = CFBridgingRelease(IORegistryEntryCreateCFProperty(gpu,CFSTR("PerformanceStatistics"),NULL,0));
            IOObjectRelease(gpu);
            if (![stats isKindOfClass:NSDictionary.class]) continue;
            NSNumber *value = stats[@"Device Utilization %"];
            if (![value isKindOfClass:NSNumber.class] || value.doubleValue < 0 || value.doubleValue > 100) continue;
            if (result >= 0) { result = -1; break; } // No defined multi-device aggregate.
            result = [value intValue];
        }
        IOObjectRelease(it);
        return result;
    }
}

static char *serialize(id data) {
    NSData *json = [NSJSONSerialization dataWithJSONObject:data options:0 error:NULL];
    if (!json || json.length > 512*1024) return NULL;
    return strndup(json.bytes,json.length);
}
static NSString *shortText(id value) {
    return [value isKindOfClass:NSString.class] && [value length] > 0 && [value length] <= 256 ? value : nil;
}
char *pulse_signature(int pid) {
    @autoreleasepool {
        NSMutableDictionary *out = [@{@"kind":@"unknown", @"verified":NSNull.null} mutableCopy];
        SecCodeRef code = NULL;
        NSDictionary *attrs = @{(__bridge NSString *)kSecGuestAttributePid:@(pid)};
        if (SecCodeCopyGuestWithAttributes(NULL,(__bridge CFDictionaryRef)attrs,0,&code) == errSecSuccess) {
            CFDictionaryRef raw = NULL;
            OSStatus err = SecCodeCopySigningInformation(code,kSecCSSigningInformation,&raw);
            CFRelease(code);
            NSDictionary *info = CFBridgingRelease(raw);
            if (err == errSecCSUnsigned) out[@"kind"] = @"unsigned";
            if (info) {
                NSNumber *flags = info[(__bridge NSString *)kSecCodeInfoFlags];
                NSArray *certs = info[(__bridge NSString *)kSecCodeInfoCertificates];
                out[@"team_id"] = shortText(info[(__bridge NSString *)kSecCodeInfoTeamIdentifier]);
                if (certs.count) {
                    out[@"kind"] = @"certificate";
                    out[@"signer"] = shortText(CFBridgingRelease(SecCertificateCopySubjectSummary((__bridge SecCertificateRef)certs.firstObject)));
                } else if (flags.unsignedIntValue & kSecCodeSignatureAdhoc) out[@"kind"] = @"ad_hoc";
                else if (!info[(__bridge NSString *)kSecCodeInfoIdentifier]) out[@"kind"] = @"unsigned";
            }
        }
        return serialize(out);
    }
}

char *pulse_plist(const unsigned char *buf, size_t size, int application) {
    @autoreleasepool {
        NSData *data = [NSData dataWithBytesNoCopy:(void *)buf length:size freeWhenDone:NO];
        NSDictionary *d = [NSPropertyListSerialization propertyListWithData:data options:NSPropertyListImmutable format:NULL error:NULL];
        if (![d isKindOfClass:NSDictionary.class]) return NULL;
        if (application) {
            NSString *identifier = shortText(d[@"CFBundleIdentifier"]);
            if (!identifier || (![d[@"CFBundlePackageType"] isEqual:@"APPL"] && ![d[@"CFBundlePackageType"] isEqual:@"FNDR"])) return NULL;
            return serialize(@{@"bundle_id":identifier,
                @"version":shortText(d[@"CFBundleShortVersionString"]) ?: NSNull.null});
        }
        NSString *label = shortText(d[@"Label"]);
        if (!label) return NULL;
        NSMutableArray *triggers = [NSMutableArray array];
        if ([d[@"RunAtLoad"] isEqual:@YES]) [triggers addObject:@"load"];
        if ([d[@"KeepAlive"] isEqual:@YES] || [d[@"KeepAlive"] isKindOfClass:NSDictionary.class])
            [triggers addObject:@"keep_alive"];
        if (d[@"StartInterval"] || d[@"StartCalendarInterval"]) [triggers addObject:@"schedule"];
        if (d[@"Sockets"] || d[@"MachServices"] || d[@"WatchPaths"] || d[@"QueueDirectories"])
            [triggers addObject:@"on_demand"];
        if (!triggers.count) [triggers addObject:@"unknown"];
        return serialize(@{@"label":label,@"triggers":triggers});
    }
}

// Legacy login registrations only. Never resolve URLs or mount volumes.
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
char *pulse_login_items(void) {
    @autoreleasepool {
        LSSharedFileListRef list = LSSharedFileListCreate(NULL,kLSSharedFileListSessionLoginItems,NULL);
        if (!list) return NULL;
        NSArray *items = CFBridgingRelease(LSSharedFileListCopySnapshot(list,NULL));
        CFRelease(list);
        if (!items) return NULL;
        NSMutableArray *names = [NSMutableArray array];
        for (id item in items) {
            NSString *name = shortText(CFBridgingRelease(LSSharedFileListItemCopyDisplayName((__bridge LSSharedFileListItemRef)item)));
            if (name && ![name containsString:@"/"]) [names addObject:name];
        }
        return serialize(names);
    }
}
#pragma clang diagnostic pop
