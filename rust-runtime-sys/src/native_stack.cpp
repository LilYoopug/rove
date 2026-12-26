// The calling thread's native stack bounds, for the VM's native stack guard
// (rove_cstack_exhausted_slow in vendor/luau ldo.cpp). Only system headers
// here: windows.h stays out of the VM's own sources.
#if defined(_WIN32) && (!defined(_WIN32_WINNT) || _WIN32_WINNT < 0x0602)
// GetCurrentThreadStackLimits is Windows 8's: MinGW headers that target an
// older Windows by default leave it out.
#undef _WIN32_WINNT
#define _WIN32_WINNT 0x0602
#endif
#include <cstddef>
#include <cstdint>

#if defined(_WIN32)
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <windows.h>
#elif defined(__APPLE__) || defined(__linux__) || defined(__ANDROID__)
#include <pthread.h>
#endif

// Writes the lowest and highest address of the calling thread's stack (it
// grows down, towards low) and returns 1, or returns 0 where they cannot be
// read. A guard page may lie at either end of the range: the guard keeps its
// reserve well inside it.
extern "C" int rove_thread_stack_bounds(uintptr_t* low, uintptr_t* high)
{
#if defined(_WIN32)
    ULONG_PTR lo = 0, hi = 0;
    GetCurrentThreadStackLimits(&lo, &hi);
    if (lo == 0 || hi <= lo)
        return 0;
    *low = uintptr_t(lo);
    *high = uintptr_t(hi);
    return 1;
#elif defined(__APPLE__)
    pthread_t self = pthread_self();
    const uintptr_t top = uintptr_t(pthread_get_stackaddr_np(self));
    const size_t size = pthread_get_stacksize_np(self);
    if (top == 0 || size == 0 || size >= top)
        return 0;
    *low = top - size;
    *high = top;
    return 1;
#elif defined(__linux__) || defined(__ANDROID__)
    // The main thread's range comes from its stack rlimit, as the kernel grows
    // that stack on demand up to it.
    pthread_attr_t attr;
    if (pthread_getattr_np(pthread_self(), &attr) != 0)
        return 0;
    void* address = nullptr;
    size_t size = 0;
    const int failed = pthread_attr_getstack(&attr, &address, &size);
    pthread_attr_destroy(&attr);
    if (failed != 0 || address == nullptr || size == 0)
        return 0;
    *low = uintptr_t(address);
    *high = uintptr_t(address) + size;
    return 1;
#else
    (void)low;
    (void)high;
    return 0;
#endif
}
