#!/bin/bash
# Whether a file for Linux (Evi's library, its program, a plugin) can be given to users: it runs on the
# oldest system Phoenix does (glibc 2.35), needs no other libraries than Phoenix has, and doesn't say who
# built it.
f=$1; bad=0
no() { echo "$(basename "$f"): $*" >&2; bad=1; }
newest=$(objdump -T "$f" | grep -oE 'GLIBC_[0-9.]+' | sort -uV | tail -1)
[ -n "$newest" ] || no "its needs can't be read"
[ "$(printf '%s\nGLIBC_2.35\n' "$newest" | sort -V | tail -1)" = GLIBC_2.35 ] || no "it needs $newest: Phoenix runs on 2.35"
for l in $(objdump -p "$f" | awk '/NEEDED/{print $2}'); do
  case $l in libc.so.6|libm.so.6|libgcc_s.so.1|ld-linux-x86-64.so.2) ;; *) no "it needs $l";; esac
done
for who in "$HOME/" "/mnt/c/Users/" "$USER/"; do
  if grep -aqF -- "$who" "$f"; then no "\"$who\" is in it: $(strings "$f" | grep -F -- "$who" | head -2 | cut -c1-200)"; fi
done
[ $bad = 0 ] && echo "  ok  $(basename "$f"): $newest, $(stat -c %s "$f") bytes"
exit $bad
