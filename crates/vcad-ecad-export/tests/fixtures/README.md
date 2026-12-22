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
