/* Counts the bytes libopus's variable-length arrays hold at once.
 *
 * The flake's `opusStack` force-includes this into libopus and points
 * stack_alloc.h's ALLOC at OPUS_STACK_ALLOC. Each array counts at the size
 * the device's compiler reserves for it, while it is in scope. Any other
 * variable-length array in libopus fails the build, so none goes uncounted.
 *
 * Only libopus's own sources (OPUS_BUILD) are held to this: the build's
 * configuration checks compile with it too.
 */
#ifndef OPUS_STACK_H
#define OPUS_STACK_H

#include <stddef.h>

#ifdef OPUS_BUILD
#ifndef VAR_ARRAYS
#error "libopus must allocate with variable-length arrays, as on the device"
#endif
#pragma GCC diagnostic error "-Wvla"
#endif

size_t opus_stack_take(size_t bytes);
void opus_stack_give(const size_t *bytes);

#define OPUS_STACK_JOIN_(a, b) a##b
#define OPUS_STACK_JOIN(a, b) OPUS_STACK_JOIN_(a, b)

#define OPUS_STACK_ALLOC(var, size, type)                                      \
    _Pragma("GCC diagnostic push")                                             \
    _Pragma("GCC diagnostic ignored \"-Wvla\"")                                \
    type var[size];                                                            \
    _Pragma("GCC diagnostic pop")                                              \
    __attribute__((cleanup(opus_stack_give)))                                  \
    const size_t OPUS_STACK_JOIN(opus_stack_, __COUNTER__) =                   \
        opus_stack_take((size_t)(size) * sizeof(type))

#endif
