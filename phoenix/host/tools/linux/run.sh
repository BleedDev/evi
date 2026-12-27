#!/bin/bash
# Starts Linux's Phoenix with Evi in WSL and says how it went: offline (a network namespace of its own),
# signed out, with a throwaway home, on its own Xvfb.
#   run.sh NAME SECONDS LIBRARY
#   KEEP=1: go on with the home the last run of NAME left (what's known of the build, crashes)
#   END=SEGV: how Phoenix is ended, a signal's name (else TERM, as closing it)
#   EXTRA="A=1 B=2": more environment
#   PLUGINS=FOLDER: installs these (as plugins.sh leaves them) and switches them on
# Needs what evi-phoenix-linux/scripts put in ~/evi-linux: pkg (Phoenix unpacked) and tools (Xvfb, ...)
NAME=$1; SECS=$2; LIB=$3; END=${END:-TERM}
W=$HOME/evi-linux; T=$W/tools/root; R=$W/runs/$NAME; LIBS=$T/usr/lib/x86_64-linux-gnu
[ -n "$KEEP" ] || rm -rf "$R"
mkdir -p "$R"/{home,rt}; chmod 700 "$R/rt"
if [ -n "$PLUGINS" ]; then
  E=$R/home/.config/evi; mkdir -p "$E/phoenix-plugins"; cp -r "$PLUGINS"/. "$E/phoenix-plugins"
  (cd "$PLUGINS" && printf '"%s":{"enabled":true}\n' *) | paste -sd, | sed 's/.*/{"plugins":{&}}/' > "$E/settings.json"
fi
cat > "$R/inner.sh" <<I
ip link set lo up; mount -t tmpfs tmpfs /tmp; mkdir -m 1777 /tmp/.X11-unix
# Xvfb looks for /usr/bin/xkbcomp: shown there inside this namespace only
mkdir -p $R/ov $R/wk; mount -t overlay overlay -o lowerdir=$T/usr/bin:/usr/bin,upperdir=$R/ov,workdir=$R/wk /usr/bin
exec unshare -U --map-user=$(id -u) --map-group=$(id -g) bash "$R/app.sh"
I
cat > "$R/app.sh" <<I
LD_LIBRARY_PATH=$LIBS $T/usr/bin/Xvfb :99 -screen 0 1280x800x24 -nolisten tcp > "$R/xvfb.log" 2>&1 & X=\$!
sleep 2
# (core=1: WSL keeps no dump of a crash, close to 1 GB each in Windows' temporary folder)
prlimit --core=1:1 env -i PATH=/usr/bin:/bin HOME="$R/home" XDG_RUNTIME_DIR="$R/rt" LANG=C.UTF-8 DISPLAY=:99 RUST_LOG=info LD_LIBRARY_PATH=$W/tools/applibs/usr/lib/x86_64-linux-gnu LD_PRELOAD=$LIB $EXTRA $W/pkg/files/Discord > "$R/out.log" 2>&1 & P=\$!
for i in \$(seq $SECS); do sleep 1; kill -0 \$P 2>/dev/null || break; done
if kill -0 \$P 2>/dev/null; then
  echo "still up after $SECS s"
  for p in /proc/[0-9]*; do
    exe=\$(readlink \$p/exe); case "\$exe" in *Xvfb|*/bash|*/sleep|"") continue;; esac
    echo "  \${p#/proc/} \$(basename "\$exe"): LD_PRELOAD \"\$(tr '\0' '\n' < \$p/environ | sed -n 's/^LD_PRELOAD=//p')\", mapped \$(grep -c "$LIB" \$p/maps), arguments \$(tr '\0' ' ' < \$p/cmdline | cut -c1-160)"
  done
  DISPLAY=:99 LD_LIBRARY_PATH=$LIBS $T/usr/bin/xwd -root -silent > "$R/screen.xwd" 2>/dev/null
  kill -$END \$P
  for i in 1 2 3 4 5; do sleep 1; kill -0 \$P 2>/dev/null || break; done
  kill -9 \$P 2>/dev/null
fi
wait \$P; echo "ended with \$?"
kill \$X
I
unshare -rn --mount --pid --fork --kill-child --mount-proc bash "$R/inner.sh"
echo "== Evi's log"; cat "$R/home/.local/share/evi/evi_phoenix.log"
echo "== Evi's files"; (cd "$R/home/.local/share/evi" && find . -type f | sort)
echo "== frames"; grep -oE 'perf: frames .*' "$R/out.log" | tail -1
