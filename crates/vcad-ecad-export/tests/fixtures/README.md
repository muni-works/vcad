# Reference boards

## `pour_edge`

Made up for `pours.rs`. A 40 x 30 mm board with a copper pour drawn exactly to the edge
(`on`), 2 mm past it (`past`), and 2 mm past it with a rectangular cutout and a slot
(`cutouts`). `*-F_Cu.gbr` is what KiCad 10.0.9 (docker image `kicad/kicad:10.0.9`) makes of
the board, without a project file and so with its default edge distance of 0.5 mm. To make
them again, copy a board to `b.kicad_pcb` in an empty folder and run there:

```sh
kicad-cli pcb drc --refill-zones --save-board -o drc.txt b.kicad_pcb
kicad-cli pcb export gerbers --layers F.Cu --no-protel-ext -o g/ b.kicad_pcb
```

## `pour_keepout`

Made up for `pours.rs`. The same size, with a pour on both layers and keepouts: one with a
hole and one with an arc, some that forbid pours on one layer or on both, one that forbids
only tracks and vias, and one inside a turned part on each side. The `.gbr` files were made
the same way, with `--layers F.Cu,B.Cu`.

## `slots`

Made up for `slots.rs`. Four copies of one part, turned by 0, 90 and 25 degrees and once on
the back. Each has two plated slots, one of them with a turn of its own, an unplated slot, a
round hole and an "oval" hole with equal sides. `slots.drl` is KiCad 10.0.9's drill file:

```sh
kicad-cli pcb export drill slots.kicad_pcb
```
