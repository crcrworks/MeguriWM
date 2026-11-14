// Read-only: dump SkyLight symtab names matching a substring.
#include <stdio.h>
#include <string.h>
#include <dlfcn.h>
#include <mach-o/dyld.h>
#include <mach-o/nlist.h>
int main(int argc, char **argv) {
  const char *img = "/System/Library/PrivateFrameworks/SkyLight.framework/Versions/A/SkyLight";
  dlopen(img, RTLD_LAZY);
  for (uint32_t i = 0; i < _dyld_image_count(); ++i) {
    if (strcmp(_dyld_get_image_name(i), img)) continue;
    intptr_t slide = _dyld_get_image_vmaddr_slide(i);
    const struct mach_header_64 *h = (const void *)_dyld_get_image_header(i);
    const struct segment_command_64 *le = 0; const struct symtab_command *st = 0;
    const uint8_t *p = (const uint8_t *)(h + 1);
    for (uint32_t c = 0; c < h->ncmds; ++c) { const struct load_command *lc = (const void *)p;
      if (lc->cmd == LC_SEGMENT_64 && !strcmp(((const struct segment_command_64 *)lc)->segname, SEG_LINKEDIT)) le = (const void *)lc;
      if (lc->cmd == LC_SYMTAB) st = (const void *)lc; p += lc->cmdsize; }
    uintptr_t base = le->vmaddr - le->fileoff + slide;
    const char *strs = (const char *)(base + st->stroff); const struct nlist_64 *syms = (const void *)(base + st->symoff);
    printf("nsyms=%u\n", st->nsyms);
    for (uint32_t s = 0; s < st->nsyms; ++s) { const char *n = strs + syms[s].n_un.n_strx;
      for (int a = 1; a < argc; ++a) if (strstr(n, argv[a])) { printf("%s\n", n); break; } }
  }
}
