# Synthetic parts for the library import tests (Phase 18)

Made-up parts written in the formats a part search service returns: symbol libraries in KiCad 6's
format and footprints in KiCad 5's `(module …)` format. They are not copies of any vendor's model.

- `tv-ldo33.kicad_sym`, `tv-ldo33.kicad_mod`: a 5-pin regulator in a SOT-23-5 sized package, with a `Height` field (1.1 mm) and a model file name that is not supplied.
- `tv-wifi-mod.kicad_sym`, `tv-wifi-mod.kicad_mod`: a 9-pin module with an exposed ground pad (pad 10, which has no pin).
- `tv-usbc-6p.kicad_sym`: a USB-C receptacle symbol whose pins are numbered as KiCad's GCT USB4125 6-pin footprint (imported with `use_footprint`).
- `tv-broken.kicad_mod`: the regulator's footprint with pad 5 missing.
