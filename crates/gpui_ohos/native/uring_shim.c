// 应用的 seccomp 策略拒绝 io_uring_setup（拒绝方式是 SIGSYS 直接杀进程），而 libuv 建事件
// 循环时无条件探测它 —— deps/uv/src/unix/linux.c 的 uv__use_io_uring() 对非 SQPOLL 路径直接
// return 1，UV_USE_IO_URING 只影响 SQPOLL，所以环境变量关不掉它。于是应用里任何 node 脚本
// 都会在事件循环初始化的那一刻被打死。
//
// node 由谁提供并不确定（用户自己安装、公共 hnp 里那份、或者临时自带），所以这一层跟着应用
// 走：应用 cdylib 在 napi::install 里把同目录的 liburing_shim.so 写进 LD_PRELOAD，应用派生的
// 每个子进程都会带上它。本库把 libc 的 syscall() 换掉，只有 425 返回 -1/ENOSYS，libuv 拿到 -1
// 会安静地退回 epoll（同文件 uv__io_uring_setup() 之后就是 if (ringfd == -1) return;），其余
// 调用连同参数原样转给真正的 syscall。
//
// 这里不包含 <unistd.h> 与 <fcntl.h>：unistd.h 声明的 syscall(long, ...) 与本文件的定义冲突，
// 所以需要的东西自己声明、自己取值（Linux 上固定）。
#define _GNU_SOURCE
#include <dlfcn.h>
#include <errno.h>

#define IO_URING_SETUP 425

typedef long (*SyscallFn)(long, long, long, long, long, long, long);

static SyscallFn real_syscall;

__attribute__((constructor)) static void ResolveReal(void) {
    real_syscall = (SyscallFn)dlsym(RTLD_NEXT, "syscall");
}

// 接口与 musl 的 syscall(2) 一致：前六个参数按需传递，多读到的寄存器值会被真正的 syscall
// 一并交给内核，而内核按系统调用号只取自己需要的那些。
long syscall(long number, long a1, long a2, long a3, long a4, long a5, long a6) {
    if (number == IO_URING_SETUP) {
        errno = ENOSYS;
        return -1;
    }
    if (real_syscall == 0) {
        real_syscall = (SyscallFn)dlsym(RTLD_NEXT, "syscall");
        if (real_syscall == 0) {
            errno = ENOSYS;
            return -1;
        }
    }
    return real_syscall(number, a1, a2, a3, a4, a5, a6);
}
