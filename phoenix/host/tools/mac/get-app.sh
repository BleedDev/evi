#!/bin/bash
# Discord's own Phoenix for the Mac, downloaded from Discord and unpacked (never installed). Says where its
# program is.
#   get-app.sh 2.0.102170 arm64|x64 <new folder>
set -e
version=$1; arch=$2; mkdir "$3"; cd "$3"
if ! command -v brotli > /dev/null; then
  { if command -v brew > /dev/null; then brew install brotli; else sudo apt-get install -y brotli; fi; } >&2
fi
curl -sSf "https://stable.dl2.discordapp.net/distro/phoenix/stable/osx/$arch/$version/full.distro" | brotli -d | tar -x
echo "$PWD/files/Discord.app/Contents/MacOS/Discord"
