#import <AppKit/AppKit.h>
#include <bsm/libbsm.h>
#include <mach/mach.h>
#include <dlfcn.h>
#include <signal.h>

// Optional Darwin SPI. Never substitute kill(pid, ...): PID reuse between
// the last identity check and delivery must still be handled by the kernel.
typedef int (*TokenSignal)(audit_token_t *, int);
static TokenSignal tokenSignal(void) {
    return (TokenSignal)dlsym(RTLD_DEFAULT, "proc_signal_with_audittoken");
}

_Static_assert(sizeof(audit_token_t) == 8*sizeof(uint32_t), "audit token ABI");
int pulse_exit_capture(pid_t pid, audit_token_t *out) {
    if (pid <= 1 || pid == getpid() || getuid() == 0 || getuid() != geteuid()) return EPERM;
    if (!tokenSignal()) return ENOTSUP;
    mach_port_t task = MACH_PORT_NULL;
    if (task_name_for_pid(mach_task_self(), pid, &task) != KERN_SUCCESS) return EPERM;
    mach_msg_type_number_t count = TASK_AUDIT_TOKEN_COUNT;
    kern_return_t result = task_info(task, TASK_AUDIT_TOKEN, (task_info_t)out, &count);
    mach_port_deallocate(mach_task_self(), task);
    if (result != KERN_SUCCESS || count != TASK_AUDIT_TOKEN_COUNT) return EPERM;
    if (audit_token_to_pid(*out) != pid || audit_token_to_euid(*out) != geteuid() ||
        audit_token_to_ruid(*out) != getuid()) return EPERM;
    return 0;
}

int pulse_exit_request(pid_t pid, const audit_token_t *expected) {
    @autoreleasepool {
        NSRunningApplication *app = [NSRunningApplication runningApplicationWithProcessIdentifier:pid];
        audit_token_t current = {0};
        int err = pulse_exit_capture(pid, &current);
        if (err) return err;
        if (memcmp(expected, &current, sizeof(current))) return ESTALE;
        if (app && app.activationPolicy == NSApplicationActivationPolicyRegular) {
            if (!NSThread.isMainThread || app.terminated || app.processIdentifier != pid) return EPERM;
            return [app terminate] ? 0 : ECANCELED;
        }
        TokenSignal send = tokenSignal();
        return send ? send(&current, SIGTERM) : ENOTSUP;
    }
}
