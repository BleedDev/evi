#!/bin/bash
# Runs a command with an X server and a session bus made for it alone, so nothing of this PC's desktop is
# asked: tests of Evi's desktop services (sys/linux) that are left out otherwise.
#   desktop.sh tools/linux/build.sh test --release -p evi_core sys::linux -- --include-ignored
W=$HOME/evi-linux; T=$W/tools/root; LIBS=$T/usr/lib/x86_64-linux-gnu; R=$(mktemp -d)
mkdir -p "$R"/{rt,ov,wk,X}; chmod 700 "$R/rt"
printf '%q ' "$@" > "$R/command"
cat > "$R/inner.sh" <<I
mount --bind $R/X /tmp/.X11-unix 2>/dev/null
# Xvfb looks for /usr/bin/xkbcomp: shown there inside this namespace only
mount -t overlay overlay -o lowerdir=$T/usr/bin:/usr/bin,upperdir=$R/ov,workdir=$R/wk /usr/bin
exec unshare -U --map-user=$(id -u) --map-group=$(id -g) bash "$R/app.sh"
I
cat > "$R/app.sh" <<I
LD_LIBRARY_PATH=$LIBS $T/usr/bin/Xvfb :97 -screen 0 640x480x24 -nolisten tcp > "$R/xvfb.log" 2>&1 & X=\$!
sleep 1
unset WAYLAND_DISPLAY PULSE_SERVER
export DISPLAY=:97 XDG_RUNTIME_DIR=$R/rt
dbus-run-session -- bash "$R/command"; r=\$?
kill \$X
exit \$r
I
unshare -r --mount bash "$R/inner.sh"; r=$?
rm -rf "$R"
exit $r
