#!/bin/bash
# Tries the finished program `evi` in WSL as a user would: in throwaway homes, with Discord's own packages
# (.deb and .tar.gz) and Phoenix itself, offline and signed out.
#   setup-test.sh PROGRAM VERSION NEWER ITS-VERSION     (NEWER: one built with EVI_AS_VERSION, to update to)
# Needs what evi-phoenix-linux/scripts put in ~/evi-linux: boot-deb, boot-tgz, pkg and tools
V=$2; N=$4; here=$(cd "$(dirname "$0")" && pwd)
W=$HOME/evi-linux; T=$W/tools/root; R=$W/runs/setup-test; rm -rf "$R"; mkdir -p "$R/rt"; chmod 700 "$R/rt"
# (/tmp is another one in there)
EVI=$R/evi; NEW=$R/newer; cp "$1" "$EVI" && cp "$3" "$NEW" || exit 1
r=0
for part in deb tgz; do
  # The .deb's files at their real places and Phoenix in the user's folder, in this namespace only
  [ $part = deb ] && usr=$W/boot-deb/usr/bin:$T/usr/bin:/usr/bin || usr=$T/usr/bin:/usr/bin
  mkdir -p "$R/$part"/{ov,wk,ov2,wk2}
  cat > "$R/$part/outer.sh" <<I
ip link set lo up; mount -t tmpfs tmpfs /tmp; mkdir -m 1777 /tmp/.X11-unix
[ $part = tgz ] || mount -t overlay overlay -o lowerdir=$W/boot-deb/usr/share:/usr/share,upperdir=$R/$part/ov,workdir=$R/$part/wk /usr/share || exit 1
mount -t overlay overlay -o lowerdir=$usr,upperdir=$R/$part/ov2,workdir=$R/$part/wk2 /usr/bin || exit 1
mkdir -p $R/$part/home/.config/discord/phoenix-2.0.102204
mount --bind $W/pkg/files $R/$part/home/.config/discord/phoenix-2.0.102204 || exit 1
exec unshare -U --map-user=$(id -u) --map-group=$(id -g) bash $here/setup-test-inside.sh $part "$EVI" "$V" "$NEW" "$N" "$R"
I
  timeout -k 5 300 unshare -rn --mount --pid --fork --kill-child --mount-proc bash "$R/$part/outer.sh" || r=1
done
[ $r = 0 ] && rm -rf "$R"
exit $r
