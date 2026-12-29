# Compare two builds of the engine

Counts the instructions of each query on two checkouts and checks that the answers are the same.
Work branch only. Do not merge.

Needs `valgrind` and a folder with `sp2b.ttl` and `watdiv.nt`:

```sh
bench/sp2b/gen.sh 5000000 $DATA/sp2b.ttl      # the tool reads the first million lines
bench/watdiv/gen.sh 100 $DATA/watdiv.nt
```

```sh
export DATA=...
./build.sh base <checkout of main>            # one after the other, same target folder
./build.sh new  <checkout of the change>
for v in base new; do ./count.sh $v sp2b; ./count.sh $v watdiv; done
./compare.py sp2b; ./compare.py watdiv
```

- One query: `./count.sh new sp2b q12c`. Several: `q12c,q07`.
- Another set: `QUERIES=$PWD/more-queries/exists ./count.sh new watdiv`.
- Counts use one thread and a deadline, as the server does.
- Times instead of counts: `QUERIES=$PWD/queries out/new sp2b 5 q07 clean time` prints parse and run time in microseconds for each of 5 rounds.
- After an update: replace `clean` by `ins`, `del`, `hit`, `big` or `both`. Under limits: replace `time` by `rows`, `bytes` or `none`.
- Loading: `out/new sp2b load` prints triples, microseconds and peak memory in KB.
- Very small queries move by tens of percent through memory layout. Run such a query alone before you trust it.
