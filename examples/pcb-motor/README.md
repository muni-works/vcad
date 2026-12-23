# PCB-Stator Axial-Flux Motor (rare-earth-free)

A 70 mm axial-flux motor whose stator is a 2-layer/2 oz PCB (9 slots / 6 poles,
3-phase wye) and whose field comes from ceramic Y30 ferrite discs — **zero
rare-earth content**. Designed, checked, and priced entirely through the vcad
MCP toolchain across three sessions; this example is the third pass. It is a
design only: no board or motor has been made, so every number here is computed.

![stator v3](fab/stator-v3-board.png)

## What's here

| File | What |
|---|---|
| `stator-v3.vcad` | Winding board — 0 violations in vcad's own DRC; KiCad 10.0.9, with the board's own rules, reports 3, expected at the star point, where four nets meet by design. All 9 coils carry current (`check_winding`), receipt `0ae94635c8a7cdb4` |
| `motor-assembly-v3.vcad` | Full assembly (board via `solid_from_board`, 11 parts) with named clearance assertions |
| `rotor-back-iron-v3.vcad`, `stator-back-iron-v3.vcad` | SendCutSend steel discs (2.7 mm mild steel) |
| `rotor-dragcup.vcad` | Optional all-copper induction rotor — **calculated NOT to self-start** (margin 0.005 vs bearing friction); kept as an eddy-current demo |
| `motor-base.vcad` | 3D-printed bearing tower (2× 608-ZZ); export STL via `export_cad` |
| `fab/BOM-v3.md` / `.csv` | BOM with estimated prices, $269.32 landed |
| `fab/VERIFICATION-v3.md` | Tool-emitted verification ledger |
| `scripts/pipeline.py` | The whole build+verify pipeline as one script |
| `scripts/stator-board.mjs` | Just the stator board (pipeline B1–B4) over stdio — regenerates `stator-v3.vcad`, the gerbers and the PNG |
| `scripts/mcp-bridge.mjs` | stdio→HTTP bridge for driving a local MCP build |

## Computed numbers

- PM config: B_gap 0.155 T (fringing-derated MEC), **Kt 3.7 mN·m/A**, ~7 mN·m @ 1.5 A,
  self-start margin **9.25** with 608-ZZ shielded bearings (2RS contact seals drop it
  to 1.39 — the bearing spec matters).
- Induction (coils-only) config: locked-rotor 18.5 µN·m — ~100× under bearing friction.
  Magnet-free PCB induction at this scale is a physics demo, not a motor.
- Clearances (computed from the model, re-runnable): air gap 1.000 mm, magnet↔screw-heads
  3.15 mm, shaft↔bearing slip fit 0.0498 mm, plus three more — all asserted ≥ spec.

## Regenerating fab outputs

> **2026-11-16 fix:** the board as first committed had 2 of its 9 coils open
> (the first coil of PHB and of PHC) while vcad's own DRC reported 0. See the addendum in
> `fab/VERIFICATION-v3.md`. The earlier gerbers have those two coils dead.

> **2026-12-22:** the stator's gerbers are removed. They held teardrops, extra
> copper that vcad added on export and that no check had seen. No new short was
> found in them, but they come back only once vcad exports what it checked.
> `scripts/stator-board.mjs` with the published 0.11.0-main.171 still adds them.

> **2026-12-22:** the rotor's gerbers are removed too. Their copper fill ran
> right up to the board edge and the cutouts. The published `@vcad/mcp`
> 0.11.0-main.171 still fills up to the edge, so exporting the rotor with it
> brings the fault back.

Everything derives from the `.vcad` files: `export_gerber` for boards, `export_cad`
(STEP) for the sheet-metal irons, `quote_manufacturing` / `sheet_metal_cost` for
prices, `scripts/pipeline.py` for the full pass including regression checks,
`node scripts/stator-board.mjs` for the stator board alone. Both fail closed on
`check_winding` (every coil carries its phase current with the planned sign).
