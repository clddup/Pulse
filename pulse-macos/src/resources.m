// Use the SDK's native structures. No private frameworks or elevated helpers.
#import <Foundation/Foundation.h>
#import <IOKit/IOKitLib.h>
#import <IOKit/ps/IOPowerSources.h>
#import <IOKit/ps/IOPSKeys.h>
#include <libproc.h>
#include <sys/resource.h>
#include <sys/sysctl.h>
#include <net/if.h>
#include <net/if_types.h>
#include <net/route.h>
#include <net/if_dl.h>

int pulse_usage(int pid, struct rusage_info_v0 *base, uint64_t *extra) {
    struct rusage_info_v6 v = {0};
    int level = RUSAGE_INFO_V6;
    if (proc_pid_rusage(pid, level, (rusage_info_t *)&v)) {
        if (errno != EINVAL && errno != ENOTSUP) return -1;
        level = RUSAGE_INFO_V2;
        if (proc_pid_rusage(pid, level, (rusage_info_t *)&v))
            return proc_pid_rusage(pid, RUSAGE_INFO_V0, (rusage_info_t *)base);
    }
    _Static_assert(sizeof(*base) == offsetof(struct rusage_info_v6,ri_child_user_time), "unexpected rusage ABI");
    memcpy(base, &v, sizeof(*base));
    extra[0] = v.ri_diskio_bytesread;
    extra[1] = v.ri_diskio_byteswritten;
    extra[2] = v.ri_energy_nj;
    return level;
}

// Counters: read, written, device-set fingerprint. A device change breaks deltas.
int pulse_disk(uint64_t *out) {
    @autoreleasepool {
        io_iterator_t it;
        if (IOServiceGetMatchingServices(kIOMainPortDefault,IOServiceMatching("IOBlockStorageDriver"),&it)) return 0;
        int count = 0;
        io_service_t disk;
        while ((disk = IOIteratorNext(it))) {
            uint64_t key;
            NSDictionary *stats = CFBridgingRelease(IORegistryEntryCreateCFProperty(disk,CFSTR("Statistics"),NULL,0));
            NSNumber *r = stats[@"Bytes (Read)"], *w = stats[@"Bytes (Write)"];
            if (r && w && !IORegistryEntryGetRegistryEntryID(disk,&key)) {
                out[0] += r.unsignedLongLongValue;
                out[1] += w.unsignedLongLongValue;
                out[2] = out[2]*1099511628211ULL + key;
                count++;
            }
            IOObjectRelease(disk);
        }
        IOObjectRelease(it);
        return count;
    }
}

int pulse_network(uint64_t *out) {
    int mib[] = {CTL_NET,PF_ROUTE,0,0,NET_RT_IFLIST2,0};
    size_t len = 0;
    if (sysctl(mib,6,NULL,&len,NULL,0) || !len || len > 16*1024*1024) return 0;
    char *buf = malloc(len);
    if (!buf) return 0;
    int count = 0;
    if (!sysctl(mib,6,buf,&len,NULL,0)) {
        for (size_t offset=0; offset+4<=len;) {
            struct if_msghdr2 m;
            memcpy(&m,buf+offset,4);
            if (m.ifm_msglen<4 || m.ifm_msglen>len-offset) {count=0;break;}
            const char *start=buf+offset;
            offset+=m.ifm_msglen;
            if (m.ifm_type!=RTM_IFINFO2 || m.ifm_msglen<sizeof(m)+offsetof(struct sockaddr_dl,sdl_data)+2) continue;
            memcpy(&m,start,sizeof(m));
            const struct sockaddr_dl *addr=(const void *)(start+sizeof(m));
            if (!(m.ifm_flags & IFF_UP) || m.ifm_data.ifi_type != IFT_ETHER ||
                addr->sdl_nlen<2 || memcmp(addr->sdl_data,"en",2)) continue;
            out[0]+=m.ifm_data.ifi_ibytes;
            out[1]+=m.ifm_data.ifi_obytes;
            out[2]=out[2]*1099511628211ULL + m.ifm_index;
            count++;
        }
    }
    free(buf);
    return count;
}

int pulse_battery(int *out) {
    @autoreleasepool {
        id info = CFBridgingRelease(IOPSCopyPowerSourcesInfo());
        if (!info) return 0;
        NSArray *list = CFBridgingRelease(IOPSCopyPowerSourcesList((__bridge CFTypeRef)info));
        for (id source in list) {
            NSDictionary *p = (__bridge NSDictionary *)IOPSGetPowerSourceDescription((__bridge CFTypeRef)info,(__bridge CFTypeRef)source);
            if (![p[@kIOPSTypeKey] isEqual:@kIOPSInternalBatteryType]) continue;
            int cap = [p[@kIOPSMaxCapacityKey] intValue];
            NSNumber *now=p[@kIOPSCurrentCapacityKey];
            if (!now || cap<=0) continue;
            out[0] = now.intValue*100/cap;
            out[1] = [p[@kIOPSPowerSourceStateKey] isEqual:@kIOPSACPowerValue];
            out[2] = [p[@kIOPSIsChargingKey] boolValue];
            return 1;
        }
        return 0;
    }
}
