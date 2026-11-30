// Only compiled on musl hosts (see CMakeLists.txt). Flutter's prebuilt
// libflutter_linux_gtk.so is built against glibc. Under musl it needs:
//  * strtoll_l/strtoull_l, which musl lacks (the locale is ignored; the
//    engine parses numbers in the C locale);
//  * glibc's locale_t layout: its libc++ reads the ctype tables straight
//    from the struct newlocale() returns (offset 0x68). As gcompat does, we
//    return a struct with musl's state at the front (musl's own code keeps
//    working) and glibc's ctype pointers where glibc code expects them;
//  * a usable main-thread stack: Dart runs on the platform (main) thread and
//    sizes its stack limit from pthread_getattr_np(), which on musl reports
//    only the part of the main stack already mapped. We pre-fault 6 MiB at
//    startup (within the usual 8 MiB rlimit).
#include <alloca.h>
#include <dlfcn.h>
#include <locale.h>
#include <stdlib.h>

extern "C" {

#define MSV_EXPORT __attribute__((visibility("default")))

MSV_EXPORT long long strtoll_l(const char* s, char** end, int base, locale_t) {
  return strtoll(s, end, base);
}

MSV_EXPORT unsigned long long strtoull_l(const char* s, char** end, int base, locale_t) {
  return strtoull(s, end, base);
}

const unsigned short** __ctype_b_loc(void);
const int** __ctype_tolower_loc(void);
const int** __ctype_toupper_loc(void);

struct glibc_locale {
  void* locales[13];  // musl's locale state lives here (6 pointers)
  const unsigned short* ctype_b;
  const int* ctype_tolower;
  const int* ctype_toupper;
  const char* names[13];
};

MSV_EXPORT locale_t newlocale(int mask, const char* name, locale_t base) {
  using real_t = locale_t (*)(int, const char*, locale_t);
  static real_t real = reinterpret_cast<real_t>(dlsym(RTLD_NEXT, "newlocale"));
  auto* ret = reinterpret_cast<glibc_locale*>(base);
  if (ret == nullptr) {
    ret = static_cast<glibc_locale*>(calloc(1, sizeof(glibc_locale)));
    if (ret == nullptr) return nullptr;
    mask = LC_ALL_MASK;
  }
  // With a non-null, heap-allocated base musl updates it in place.
  if (real(mask, name, reinterpret_cast<locale_t>(ret)) == nullptr) return nullptr;
  ret->ctype_b = *__ctype_b_loc();
  ret->ctype_tolower = *__ctype_tolower_loc();
  ret->ctype_toupper = *__ctype_toupper_loc();
  for (auto& n : ret->names) n = "C";
  return reinterpret_cast<locale_t>(ret);
}

MSV_EXPORT locale_t duplocale(locale_t loc) {
  if (loc == LC_GLOBAL_LOCALE) return newlocale(LC_ALL_MASK, "", nullptr);
  auto* ret = static_cast<glibc_locale*>(malloc(sizeof(glibc_locale)));
  if (ret == nullptr) return nullptr;
  *ret = *reinterpret_cast<glibc_locale*>(loc);
  return reinterpret_cast<locale_t>(ret);
}

}  // extern "C"

namespace {

__attribute__((noinline)) void GrowMainStack() {
  constexpr size_t kWant = 6u << 20;
  volatile char* p = static_cast<volatile char*>(alloca(kWant));
  for (size_t i = kWant; i >= 4096; i -= 4096) p[i - 1] = 0;
}

__attribute__((constructor)) void MsvMuslInit() { GrowMainStack(); }

}  // namespace
