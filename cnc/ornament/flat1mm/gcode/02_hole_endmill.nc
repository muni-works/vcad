( 02_hole_endmill.nc )
( TOOL: 1/8in (3.175 mm) 2-flute flat endmill )
( WCS: X0 Y0 = stock FRONT-LEFT corner, Z0 = stock TOP surface. Stock 101.6 x 101.6 x 3.175 MDF )
( Disc centre at X50.800 Y47.550; hang hole at X50.800 Y91.150 )
( Helical bore 4.0 mm hang hole, tool-centre r=0.4125, 0.4 mm/rev to Z-3.4 )
( Run BEFORE the profile (part still fully held). )
G21 G90 G17 G94
G0 Z5.0
M3 S10000
G4 P3 ( spindle spin-up: P is SECONDS on Grbl )
G0 X51.212 Y91.15
G0 Z0.5
G1 Z0 F150
G1 F300
G2 X51.212 Y91.15 Z-0.4 I-0.413 J0
G2 X51.212 Y91.15 Z-0.8 I-0.413 J0
G2 X51.212 Y91.15 Z-1.2 I-0.413 J0
G2 X51.212 Y91.15 Z-1.6 I-0.413 J0
G2 X51.212 Y91.15 Z-2 I-0.413 J0
G2 X51.212 Y91.15 Z-2.4 I-0.413 J0
G2 X51.212 Y91.15 Z-2.8 I-0.413 J0
G2 X51.212 Y91.15 Z-3.2 I-0.413 J0
G2 X51.212 Y91.15 Z-3.4 I-0.413 J0
G2 X51.212 Y91.15 I-0.413 J0 ( clean-up lap at bottom )
G1 X50.8 Y91.15 ( move to centre before retract )
G0 Z5.0
M5
G0 X5 Y95 ( park back-left, away from part )
M30
