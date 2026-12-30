/* musl 没有 robust mutex，rustix 会引用这两个符号，ENOTSUP = 95；原型照 POSIX 写。 */
#include <pthread.h>

int pthread_mutexattr_setrobust(pthread_mutexattr_t *attr, int robustness) {
    (void)attr;
    (void)robustness;
    return 95;
}

int pthread_mutex_consistent(pthread_mutex_t *mutex) {
    (void)mutex;
    return 95;
}

/* libgcc 展开器的入口，OHOS 不发这几个符号，cdylib 用它登记帧信息。 */
void __register_frame_info(void *begin, void *object) { (void)begin; (void)object; }
void __deregister_frame_info(void *begin) { (void)begin; }
void __at_fini(void) { }
