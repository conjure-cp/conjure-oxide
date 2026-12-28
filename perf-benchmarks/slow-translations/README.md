# Slow Essence to Minion translations

Thirteen MiniZinc Challenge 2022 and 2026 instances from the minion-verif experiments, expressed in Essence. Each directory contains one shared model and the original parameter files used on Dietrich. Start with `easy_01` for a shorter run or `medium_05` for the largest measured slowdown.

From the Conjure Oxide checkout, use a release build of the CLI.

```sh
cargo build --release -p conjure-cp-cli
./perf-benchmarks/slow-translations/run.sh medium_05
```

Use `--dry-run all` to see all 13 commands. Pass one or more case names, or `all` to run them in sequence. Set `CONJURE_OXIDE_BIN` to compare another binary. The script defaults to four Rayon threads, prints elapsed time and saves each Minion file and Oxide statistics in a fresh temporary directory. It skips solving and certification.

## Dietrich timings in seconds

| Case | Parameter file | Oxide | Conjure + Savile Row |
| --- | --- | ---: | ---: |
| rws30 | [rws-instance-e-30-s-9.param](rotating-workforce-scheduling/rws-instance-e-30-s-9.param) | 2.78 | 2.28 |
| rws80 | [rws-instance-e-80-s-1.param](rotating-workforce-scheduling/rws-instance-e-80-s-1.param) | 15.96 | 2.62 |
| rws90 | [rws-instance-e-90-s-2.param](rotating-workforce-scheduling/rws-instance-e-90-s-2.param) | 19.07 | 2.70 |
| rws100 | [rws-instance-e-100-s-2.param](rotating-workforce-scheduling/rws-instance-e-100-s-2.param) | 25.12 | 2.85 |
| easy_01 | [easy_01.param](nonogram/easy_01.param) | 14.55 | 2.54 |
| medium_05 | [medium_05.param](nonogram/medium_05.param) | 225.54 | 3.32 |
| hard_01 | [hard_01.param](nonogram/hard_01.param) | >638 | 4.46 |
| hard_02 | [hard_02.param](nonogram/hard_02.param) | >638 | 4.26 |
| hard_03 | [hard_03.param](nonogram/hard_03.param) | >638 | 4.33 |
| i24 | [instance-i24.param](gcc-benchmark/instance-i24.param) | >638 | 10.88 |
| l35_1 | [instance-l35_1.param](gcc-benchmark/instance-l35_1.param) | 20.96 | 2.53 |
| l42_3 | [instance-l42_3.param](gcc-benchmark/instance-l42_3.param) | >638 | 7.74 |
| l42_6 | [instance-l42_6.param](gcc-benchmark/instance-l42_6.param) | >638 | 18.24 |

Use [rotating-workforce-scheduling.essence](rotating-workforce-scheduling/rotating-workforce-scheduling.essence) for all four RWS cases, [non.essence](nonogram/non.essence) for the nonograms and [roomsgcc.essence](gcc-benchmark/roomsgcc.essence) for the room allocation cases. The three models and all 13 parameters match the frozen experiment inputs byte for byte.

Both columns measure wall time through writing the Minion file. The six lower bounds were still running at 22:27:26 UTC on 28 December 2026. The original trials launched 34 cases concurrently on Dietrich. Expect different times in isolation.

Oxide used revision `c3e7c07032` with the ordinary Minion rules. Conjure 2.6.1 generated one Essence′ model per invocation and translated the parameter. Savile Row 1.11.1 used `-minion -O1 -aggregate` to avoid invoking Minion for domain filtering. The comparison is about translation cost only. See `results/essence/dietrich/translation-only/` in minion-verif for individual stage times.
