# ice-viz — iCE40UP5K + RP2040 FPGA dev board

> **This board isn't finished. Don't make it.** KiCad 10.0.9, with the
> board's own rules, reports 9 errors and 9 open connections on it. The errors
> are pads with too few links to the copper fill. The open connections are
> parts of 3V3 that aren't joined once KiCad fills the copper again. USB D−
> also barely touches its pad on R4. The board has to be routed again. Until
> then there are no fabrication files here.

A pico-ice-style starter FPGA board designed entirely through the vcad MCP
tools: Lattice iCE40UP5K-SG48 with an RP2040 as on-board USB-C programmer
(shared SPI bus to the W25Q32 bitstream flash, CRESET/CDONE under RP2040
control — drag-and-drop UF2 programming, no external programmer), a 14-pin
header matching the common 2.8" ILI9341 SPI display breakout (+ XPT2046
touch), SWD header, and 8 spare FPGA IOs. 46×40.5 mm 2-layer (GND pour on the
back, 3V3 pour on the front), JLCPCB-compatible rules.

![top view](board-top.png)

- `ice-viz.vcad` — the parametric source; reopen with the MCP `load_document`
  tool or vcad.io to edit and re-export.
- `fab/` — only the editable KiCad 9 exports (`ice-viz.kicad_sch`,
  `ice-viz.kicad_pcb`), of the board in its unfinished state.
- `layout/` — the floorplan (`layout.mjs`: placements plus the hand pre-routes
  for the two core supplies) and `relayout.mjs`, which replays it through the
  MCP server (`set_placement` → `route_nets` → DRC → export) and regenerates
  `ice-viz.vcad` and `fab/`: `node layout/relayout.mjs`. It also writes
  fabrication files; don't use them, for the reasons above.

Still to do besides the routing: verify the iCE40 SG48 and RP2040 pin maps against the
datasheets, and eyeball the parametric USB-C/QFN land patterns in KiCad.
