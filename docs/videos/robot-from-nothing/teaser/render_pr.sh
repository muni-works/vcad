#!/bin/sh
# photoreal passes for the text-free cut (run on mew from this directory)
B=${VCAD_RENDER:-vcad-render}
PR="--photoreal --spp 64 --lighting warm-studio --backdrop studio --aperture 0.01"
rm -rf pr_frames_assemble pr_frames_walk
nice $B rose-anim.vcad --animate shot_assemble.json $PR --size 1920x1080 -o pr_frames_assemble
nice $B rose-walk.vcad --animate shot_walk.json $PR --size 2496x1404 -o pr_frames_walk
