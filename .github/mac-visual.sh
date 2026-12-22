#!/bin/bash
# mac-visual.sh app out
app=$1; out=$2
shot() { screencapture -x "$out/$1.png"; }
open_scene() { FERRIPOST_REVIEW_SIZE=1400x900 "$app" "$1" >"$out/$1.log" 2>&1 & pid=$!; sleep 8; }
system_profiler SPDisplaysDataType >"$out/display.txt"
open_scene inbox
shot inbox
cliclick kd:cmd t:k ku:cmd; sleep 2; shot palette
cliclick kp:esc; sleep 1; shot palette-closed
kill $pid
for scene in reply compose settings calendar waiting; do open_scene $scene; shot $scene; kill $pid; done
true
