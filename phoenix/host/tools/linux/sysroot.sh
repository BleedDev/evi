#!/bin/bash
# The C library Evi for Linux is built against: Ubuntu 22.04's (glibc 2.35, the oldest Phoenix itself
# runs on), unpacked into a folder of its own; the PC's stays as it is. Says where it is.
S=$HOME/evi-linux/tools/sysroot-2.35
if [ ! -f "$S/done" ]; then
  rm -rf "$S"; mkdir -p "$S/debs" || exit 1
  while read -r sha path; do
    f=$S/debs/$(basename "$path")
    curl -sSf --retry 3 "http://archive.ubuntu.com/ubuntu/pool/main/$path" -o "$f" && echo "$sha  $f" | sha256sum -c --quiet || exit 1
    dpkg-deb -x "$f" "$S" || exit 1
  done <<'P'
ea9a27e0ebdd0cfc9c750d94f8074f3a35d1f97dcc77ae04c370fb498a6b6db2 g/glibc/libc6_2.35-0ubuntu3_amd64.deb
cc37cab5c60bcfe4bbf289a8002f369949a41ed46e8b51a0503a001099370c56 g/glibc/libc6-dev_2.35-0ubuntu3_amd64.deb
1b2a93020593c9e94a25f750ce442da5a6e8ff48a20f52cec92dfc3fa35336d8 l/linux/linux-libc-dev_5.15.0-25.25_amd64.deb
c9a93721431be07557c810d7e1b24c3b3c51f398334ded104362a68a415b9e61 g/gcc-12/libgcc-s1_12-20220319-1ubuntu1_amd64.deb
P
  # (22.04 has /lib as a link to /usr/lib, which these packages don't bring)
  [ -e "$S/lib64" ] || ln -s lib "$S/lib64"
  touch "$S/done"
fi
echo "$S"
