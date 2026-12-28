# Research highlights

The engineering goal is to preserve quiet speech and word onsets during keyboard and desk noise on CPU-only systems. The current work is experimental.

- Input history can change how a speech enhancer responds to an identical onset. Report absolute error as well as improvement relative to the unmodified run.
- A noise-only test can miss interference that returns during speech. Use isolated noises, overlapping speech and previously unused sources. A waveform score alone does not establish intelligibility.
- Back-to-back inference can underestimate CPU cost at live audio intervals. Measure the host and workers together, with realistic scheduling and competing workloads.
- A host meeting its callback deadline can still deliver substituted samples. Track substitutions separately and verify outputs after alignment.

These observations do not establish general superiority over other products. The long-term CPU targets are 8% in ordinary use and 10% under load, relative to one logical processor. Sustained compliance has not been demonstrated.

## Evaluation method

A residual fitted to the same 10 ms used for scoring can appear useful even after the input phases are randomized. Compare such scores with coefficients estimated in a disjoint window and with negative controls at matched energy. Allow for the receptive field of any upstream enhancer when selecting the gap. Report changes in background energy and large individual regressions alongside aggregate error.

For real-time scheduling studies, separate wall-clock callback duration from thread cycles, discarded worker results and samples delivered to the host. Synchronous diagnostics can disturb the timing being measured.
