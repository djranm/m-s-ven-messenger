/*
 * Dev-machine workaround for running Flutter's glibc-built engine binaries
 * (flutter_tester, libflutter_linux_gtk.so) on musl via gcompat, which lacks
 * the locale-taking strtoll_l/strtoull_l. It also raises musl's default
 * thread stack size (128 KiB) to glibc's 8 MiB: the engine starts the Dart UI
 * thread with default attributes and overflows the small musl stack. For
 * the main thread, musl's pthread_getattr_np reports only the stack that is
 * already mapped, which the Dart VM then uses as its limit, so the
 * constructor pre-faults a few MiB of the main stack.
 * Not shipped with the app.
 *
 *   cc -shared -fPIC -O2 -o build/gcompat_shim.so tool/gcompat_shim.c
 *   LD_PRELOAD=$PWD/build/gcompat_shim.so flutter test
 */
#define _GNU_SOURCE
#include <locale.h>
#include <pthread.h>
#include <stdlib.h>

#include <alloca.h>

__attribute__((noinline)) static void msv_grow_main_stack(void) {
  const size_t want = 6u << 20;
  volatile char *p = alloca(want);
  for (size_t i = want; i >= 4096; i -= 4096) p[i - 1] = 0;
}

__attribute__((constructor)) static void msv_big_default_stacks(void) {
  msv_grow_main_stack();
  pthread_attr_t a;
  if (pthread_attr_init(&a) == 0) {
    pthread_attr_setstacksize(&a, 8u << 20);
    pthread_setattr_default_np(&a);
    pthread_attr_destroy(&a);
  }
}

long long strtoll_l(const char *s, char **end, int base, locale_t loc) {
  (void)loc;
  return strtoll(s, end, base);
}

unsigned long long strtoull_l(const char *s, char **end, int base, locale_t loc) {
  (void)loc;
  return strtoull(s, end, base);
}
