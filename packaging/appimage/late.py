#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""late.py LIB.so[=FUNCTION] ... > late.c: C for one small library that has every function of these, each a jump to the real one, looked up when the program
starts. The player is linked with it in place of the real ones: the system's own are used (they have to fit its drivers and servers), and a system without
one of them still starts the program. Its functions then do nothing and answer 0, which reads as "not here".
With =FUNCTION a library too old to have it counts as none. LIST.txt in place of a library: its name in the first line, a function in each other.
Each library finds its own functions before ours (RTLD_DEEPBIND): a newer PipeWire calls itself while it is being opened, when our table is still empty."""
import re
import subprocess
import sys

# What a missing library's functions answer where 0 would mean "it worked": 1 is VDP_STATUS_NO_IMPLEMENTATION. The others were looked at one by one: their first
# call gives a pointer or a yes, so 0 is "none" (libva: vaGetDisplay*, libpulse: *_new, libXrandr, libXss, libXpresent: *QueryExtension).
REFUSES = {"libvdpau.so.1"}


def run(*command):
    return subprocess.run(command, capture_output=True, text=True, check=True).stdout


libs = []
for path, _, must in (a.partition("=") for a in sys.argv[1:]):
    if path.endswith(".txt"):
        soname, *names = open(path).read().split()
    else:
        soname = re.search(r"SONAME\s+(\S+)", run("objdump", "-p", path))[1]
        lines = [x.split() for x in run("nm", "-D", "--defined-only", path).splitlines()]
        names = sorted({x[-1].split("@")[0] for x in lines if x[-2] in "TW"})
    names = [n for n in names if re.fullmatch(r"\w+", n) and n not in ("_init", "_fini")]
    assert not must or must in names, (path, must)
    libs.append((soname, names, must))

print("""// Made by packaging/appimage/late.py. SPDX-License-Identifier: GPL-3.0-or-later
#define _GNU_SOURCE
#include <dlfcn.h>
static long nothing(void) { return 0; }
__attribute__((unused)) static long refused(void) { return 1; }""")
for i, (soname, names, _) in enumerate(libs):
    print(f"static const char *const names{i}[] = {{{', '.join(chr(34) + n + chr(34) for n in names)}}};")
    print(f'__attribute__((visibility("hidden"))) void *late{i}[{len(names)}];')
    for k, n in enumerate(names):
        print(f'__asm__(".globl {n}\\n.type {n},@function\\n.p2align 4\\n{n}:\\nendbr64\\njmp *late{i}+{8 * k}(%rip)\\n.size {n},.-{n}\\n");')
print("__attribute__((constructor)) static void look_up(void) {\n    void *h;")
for i, (soname, names, must) in enumerate(libs):
    print(f'    h = dlopen("{soname}", RTLD_NOW | RTLD_LOCAL | RTLD_DEEPBIND);' + (f' if (h && !dlsym(h, "{must}")) h = 0;' if must else ""))
    other = "refused" if soname in REFUSES else "nothing"
    print(f"    for (unsigned k = 0; k < {len(names)}; k++) {{ void *f = h ? dlsym(h, names{i}[k]) : 0; late{i}[k] = f ? f : (void *){other}; }}")
print("}")
