図の見本です。返答で使える部品を、1 つずつ置きます。数はどれも作り物です。

## 結論の数

マージした PR は先週より 6 本増え、CI の失敗は 9 回から 4 回に減りました。

```gasho-ui
{
  "v": 1,
  "component": "stat-card",
  "source": "見本のデータ（gh pr list・gh run list の形）",
  "stats": [
    {
      "label": "マージした PR",
      "value": 23,
      "trend": [2, 4, 3, 5, 2, 4, 3],
      "trendLabels": ["12/5", "12/6", "12/7", "12/8", "12/9", "12/10", "12/11"],
      "previous": 17,
      "goodWhen": "up",
      "period": "12/5〜12/11",
      "format": { "unit": "本" }
    },
    {
      "label": "CI の失敗",
      "value": 4,
      "trend": [1, 0, 2, 0, 1, 0, 0],
      "trendLabels": ["12/5", "12/6", "12/7", "12/8", "12/9", "12/10", "12/11"],
      "previous": 9,
      "goodWhen": "down",
      "period": "12/5〜12/11",
      "format": { "unit": "回" }
    },
    {
      "label": "レビュー待ちの平均",
      "value": 11520,
      "previous": 15840,
      "goodWhen": "down",
      "period": "PR を出してからマージまで",
      "format": { "style": "duration" }
    }
  ]
}
```

## 項目ごとの比較

リポジトリ別では、Daemon が 8 本で一番多く、Web が 7 本で続きます。

```gasho-ui
{
  "v": 1,
  "component": "bar-chart",
  "title": "リポジトリ別のマージした PR",
  "caption": "12/5〜12/11・種類別",
  "source": "見本のデータ（PR の題の頭の feat・fix・chore で分けた）",
  "format": { "unit": "本" },
  "variant": "stacked",
  "series": [
    { "key": "feat", "label": "feat" },
    { "key": "fix", "label": "fix" },
    { "key": "chore", "label": "chore" }
  ],
  "data": [
    { "label": "Daemon", "feat": 5, "fix": 2, "chore": 1 },
    { "label": "Web", "feat": 4, "fix": 3, "chore": 0 },
    { "label": "Hub", "feat": 2, "fix": 1, "chore": 1 },
    { "label": "Plugins", "feat": 1, "fix": 1, "chore": 0 },
    { "label": "Mobile", "feat": 1, "fix": 0, "chore": 0 },
    { "label": "GPUI", "feat": 0, "fix": 1, "chore": 0 }
  ]
}
```

## 内訳

エージェントの使い分けは、セッションの数で Claude Code が半分を超えます。

```gasho-ui
{
  "v": 1,
  "component": "donut-chart",
  "title": "エージェント別のセッション",
  "caption": "この 30 日",
  "source": "見本のデータ（gasho-daemon session list の形）",
  "format": { "unit": "件" },
  "centerLabel": "セッション",
  "data": [
    { "label": "Claude Code", "value": 142 },
    { "label": "Codex", "value": 71 },
    { "label": "Antigravity", "value": 33 }
  ]
}
```

## 推移

CI の時間は 11 月の半ばから伸びています。期間は切り替えられます。

```gasho-ui
{
  "v": 1,
  "component": "interactive-area-chart",
  "title": "CI の所要時間（中央値）",
  "source": "見本のデータ（gh run list の所要時間の形）",
  "format": { "style": "duration" },
  "defaultRange": "30D",
  "goodWhen": "down",
  "ranges": {
    "7D": [
      { "date": "2026-12-05", "value": 535 },
      { "date": "2026-12-06", "value": 527 },
      { "date": "2026-12-07", "value": 541 },
      { "date": "2026-12-08", "value": 506 },
      { "date": "2026-12-09", "value": 567 },
      { "date": "2026-12-10", "value": 526 },
      { "date": "2026-12-11", "value": 534 }
    ],
    "30D": [
      { "date": "2026-11-12", "value": 418 },
      { "date": "2026-11-13", "value": 410 },
      { "date": "2026-11-14", "value": 388 },
      { "date": "2026-11-15", "value": 436 },
      { "date": "2026-11-16", "value": 418 },
      { "date": "2026-11-17", "value": 446 },
      { "date": "2026-11-18", "value": 418 },
      { "date": "2026-11-19", "value": 440 },
      { "date": "2026-11-20", "value": 429 },
      { "date": "2026-11-21", "value": 468 },
      { "date": "2026-11-22", "value": 424 },
      { "date": "2026-11-23", "value": 425 },
      { "date": "2026-11-24", "value": 465 },
      { "date": "2026-11-25", "value": 469 },
      { "date": "2026-11-26", "value": 438 },
      { "date": "2026-11-27", "value": 459 },
      { "date": "2026-11-28", "value": 463 },
      { "date": "2026-11-29", "value": 507 },
      { "date": "2026-11-30", "value": 505 },
      { "date": "2026-12-01", "value": 489 },
      { "date": "2026-12-02", "value": 534 },
      { "date": "2026-12-03", "value": 569 },
      { "date": "2026-12-04", "value": 546 },
      { "date": "2026-12-05", "value": 535 },
      { "date": "2026-12-06", "value": 527 },
      { "date": "2026-12-07", "value": 541 },
      { "date": "2026-12-08", "value": 506 },
      { "date": "2026-12-09", "value": 567 },
      { "date": "2026-12-10", "value": 526 },
      { "date": "2026-12-11", "value": 534 }
    ],
    "90D": [
      { "date": "2026-09-13", "value": 421 },
      { "date": "2026-09-14", "value": 422 },
      { "date": "2026-09-15", "value": 428 },
      { "date": "2026-09-16", "value": 426 },
      { "date": "2026-09-17", "value": 445 },
      { "date": "2026-09-18", "value": 423 },
      { "date": "2026-09-19", "value": 391 },
      { "date": "2026-09-20", "value": 422 },
      { "date": "2026-09-21", "value": 428 },
      { "date": "2026-09-22", "value": 417 },
      { "date": "2026-09-23", "value": 419 },
      { "date": "2026-09-24", "value": 444 },
      { "date": "2026-09-25", "value": 414 },
      { "date": "2026-09-26", "value": 432 },
      { "date": "2026-09-27", "value": 433 },
      { "date": "2026-09-28", "value": 396 },
      { "date": "2026-09-29", "value": 397 },
      { "date": "2026-09-30", "value": 404 },
      { "date": "2026-10-01", "value": 413 },
      { "date": "2026-10-02", "value": 411 },
      { "date": "2026-10-03", "value": 426 },
      { "date": "2026-10-04", "value": 394 },
      { "date": "2026-10-05", "value": 427 },
      { "date": "2026-10-06", "value": 425 },
      { "date": "2026-10-07", "value": 414 },
      { "date": "2026-10-08", "value": 444 },
      { "date": "2026-10-09", "value": 441 },
      { "date": "2026-10-10", "value": 439 },
      { "date": "2026-10-11", "value": 407 },
      { "date": "2026-10-12", "value": 429 },
      { "date": "2026-10-13", "value": 403 },
      { "date": "2026-10-14", "value": 389 },
      { "date": "2026-10-15", "value": 437 },
      { "date": "2026-10-16", "value": 453 },
      { "date": "2026-10-17", "value": 406 },
      { "date": "2026-10-18", "value": 395 },
      { "date": "2026-10-19", "value": 437 },
      { "date": "2026-10-20", "value": 409 },
      { "date": "2026-10-21", "value": 424 },
      { "date": "2026-10-22", "value": 425 },
      { "date": "2026-10-23", "value": 444 },
      { "date": "2026-10-24", "value": 395 },
      { "date": "2026-10-25", "value": 444 },
      { "date": "2026-10-26", "value": 442 },
      { "date": "2026-10-27", "value": 412 },
      { "date": "2026-10-28", "value": 387 },
      { "date": "2026-10-29", "value": 390 },
      { "date": "2026-10-30", "value": 444 },
      { "date": "2026-10-31", "value": 420 },
      { "date": "2026-11-01", "value": 422 },
      { "date": "2026-11-02", "value": 404 },
      { "date": "2026-11-03", "value": 420 },
      { "date": "2026-11-04", "value": 436 },
      { "date": "2026-11-05", "value": 391 },
      { "date": "2026-11-06", "value": 430 },
      { "date": "2026-11-07", "value": 388 },
      { "date": "2026-11-08", "value": 416 },
      { "date": "2026-11-09", "value": 429 },
      { "date": "2026-11-10", "value": 454 },
      { "date": "2026-11-11", "value": 415 },
      { "date": "2026-11-12", "value": 418 },
      { "date": "2026-11-13", "value": 410 },
      { "date": "2026-11-14", "value": 388 },
      { "date": "2026-11-15", "value": 436 },
      { "date": "2026-11-16", "value": 418 },
      { "date": "2026-11-17", "value": 446 },
      { "date": "2026-11-18", "value": 418 },
      { "date": "2026-11-19", "value": 440 },
      { "date": "2026-11-20", "value": 429 },
      { "date": "2026-11-21", "value": 468 },
      { "date": "2026-11-22", "value": 424 },
      { "date": "2026-11-23", "value": 425 },
      { "date": "2026-11-24", "value": 465 },
      { "date": "2026-11-25", "value": 469 },
      { "date": "2026-11-26", "value": 438 },
      { "date": "2026-11-27", "value": 459 },
      { "date": "2026-11-28", "value": 463 },
      { "date": "2026-11-29", "value": 507 },
      { "date": "2026-11-30", "value": 505 },
      { "date": "2026-12-01", "value": 489 },
      { "date": "2026-12-02", "value": 534 },
      { "date": "2026-12-03", "value": 569 },
      { "date": "2026-12-04", "value": 546 },
      { "date": "2026-12-05", "value": 535 },
      { "date": "2026-12-06", "value": 527 },
      { "date": "2026-12-07", "value": 541 },
      { "date": "2026-12-08", "value": 506 },
      { "date": "2026-12-09", "value": 567 },
      { "date": "2026-12-10", "value": 526 },
      { "date": "2026-12-11", "value": 534 }
    ]
  }
}
```

## 段階

Issue を起票してからマージまで進んだのは 120 件のうち 64 件です。一番抜けが大きいのは、PR を出してから CI を通るまでの間でした。

```gasho-ui
{
  "v": 1,
  "component": "funnel-chart",
  "title": "Issue からマージまで",
  "caption": "この 30 日",
  "source": "見本のデータ（Issue と PR の状態を数えた形）",
  "format": { "unit": "件" },
  "stages": [
    { "label": "起票", "value": 120 },
    { "label": "着手", "value": 104 },
    { "label": "PR を出した", "value": 96 },
    { "label": "CI を通った", "value": 71 },
    { "label": "マージ", "value": 64 }
  ]
}
```

## 日ごとのムラ

半年のコミットを、日ごとに並べます。

```gasho-ui
{
  "v": 1,
  "component": "activity-heatmap",
  "title": "この半年のコミット",
  "caption": "2026/6/13〜12/11",
  "source": "見本のデータ（git log の日付を数えた形）",
  "unit": "コミット",
  "days": [
    { "date": "2026-06-13", "value": 1 },
    { "date": "2026-06-14", "value": 0 },
    { "date": "2026-06-15", "value": 4 },
    { "date": "2026-06-16", "value": 4 },
    { "date": "2026-06-17", "value": 4 },
    { "date": "2026-06-18", "value": 0 },
    { "date": "2026-06-19", "value": 2 },
    { "date": "2026-06-20", "value": 0 },
    { "date": "2026-06-21", "value": 0 },
    { "date": "2026-06-22", "value": 3 },
    { "date": "2026-06-23", "value": 4 },
    { "date": "2026-06-24", "value": 6 },
    { "date": "2026-06-25", "value": 6 },
    { "date": "2026-06-26", "value": 2 },
    { "date": "2026-06-27", "value": 2 },
    { "date": "2026-06-28", "value": 0 },
    { "date": "2026-06-29", "value": 0 },
    { "date": "2026-06-30", "value": 6 },
    { "date": "2026-07-01", "value": 5 },
    { "date": "2026-07-02", "value": 6 },
    { "date": "2026-07-03", "value": 6 },
    { "date": "2026-07-04", "value": 0 },
    { "date": "2026-07-05", "value": 1 },
    { "date": "2026-07-06", "value": 4 },
    { "date": "2026-07-07", "value": 2 },
    { "date": "2026-07-08", "value": 0 },
    { "date": "2026-07-09", "value": 4 },
    { "date": "2026-07-10", "value": 6 },
    { "date": "2026-07-11", "value": 0 },
    { "date": "2026-07-12", "value": 0 },
    { "date": "2026-07-13", "value": 3 },
    { "date": "2026-07-14", "value": 2 },
    { "date": "2026-07-15", "value": 0 },
    { "date": "2026-07-16", "value": 3 },
    { "date": "2026-07-17", "value": 3 },
    { "date": "2026-07-18", "value": 3 },
    { "date": "2026-07-19", "value": 0 },
    { "date": "2026-07-20", "value": 6 },
    { "date": "2026-07-21", "value": 6 },
    { "date": "2026-07-22", "value": 4 },
    { "date": "2026-07-23", "value": 6 },
    { "date": "2026-07-24", "value": 0 },
    { "date": "2026-07-25", "value": 0 },
    { "date": "2026-07-26", "value": 0 },
    { "date": "2026-07-27", "value": 0 },
    { "date": "2026-07-28", "value": 0 },
    { "date": "2026-07-29", "value": 6 },
    { "date": "2026-07-30", "value": 4 },
    { "date": "2026-07-31", "value": 5 },
    { "date": "2026-08-01", "value": 0 },
    { "date": "2026-08-02", "value": 0 },
    { "date": "2026-08-03", "value": 0 },
    { "date": "2026-08-04", "value": 6 },
    { "date": "2026-08-05", "value": 5 },
    { "date": "2026-08-06", "value": 0 },
    { "date": "2026-08-07", "value": 3 },
    { "date": "2026-08-08", "value": 1 },
    { "date": "2026-08-09", "value": 4 },
    { "date": "2026-08-10", "value": 0 },
    { "date": "2026-08-11", "value": 2 },
    { "date": "2026-08-12", "value": 4 },
    { "date": "2026-08-13", "value": 0 },
    { "date": "2026-08-14", "value": 0 },
    { "date": "2026-08-15", "value": 0 },
    { "date": "2026-08-16", "value": 0 },
    { "date": "2026-08-17", "value": 5 },
    { "date": "2026-08-18", "value": 6 },
    { "date": "2026-08-19", "value": 6 },
    { "date": "2026-08-20", "value": 4 },
    { "date": "2026-08-21", "value": 4 },
    { "date": "2026-08-22", "value": 3 },
    { "date": "2026-08-23", "value": 0 },
    { "date": "2026-08-24", "value": 0 },
    { "date": "2026-08-25", "value": 6 },
    { "date": "2026-08-26", "value": 5 },
    { "date": "2026-08-27", "value": 0 },
    { "date": "2026-08-28", "value": 3 },
    { "date": "2026-08-29", "value": 0 },
    { "date": "2026-08-30", "value": 0 },
    { "date": "2026-08-31", "value": 0 },
    { "date": "2026-09-01", "value": 4 },
    { "date": "2026-09-02", "value": 4 },
    { "date": "2026-09-03", "value": 3 },
    { "date": "2026-09-04", "value": 4 },
    { "date": "2026-09-05", "value": 1 },
    { "date": "2026-09-06", "value": 1 },
    { "date": "2026-09-07", "value": 6 },
    { "date": "2026-09-08", "value": 0 },
    { "date": "2026-09-09", "value": 2 },
    { "date": "2026-09-10", "value": 4 },
    { "date": "2026-09-11", "value": 0 },
    { "date": "2026-09-12", "value": 0 },
    { "date": "2026-09-13", "value": 0 },
    { "date": "2026-09-14", "value": 0 },
    { "date": "2026-09-15", "value": 0 },
    { "date": "2026-09-16", "value": 0 },
    { "date": "2026-09-17", "value": 5 },
    { "date": "2026-09-18", "value": 4 },
    { "date": "2026-09-19", "value": 0 },
    { "date": "2026-09-20", "value": 0 },
    { "date": "2026-09-21", "value": 0 },
    { "date": "2026-09-22", "value": 3 },
    { "date": "2026-09-23", "value": 0 },
    { "date": "2026-09-24", "value": 0 },
    { "date": "2026-09-25", "value": 0 },
    { "date": "2026-09-26", "value": 0 },
    { "date": "2026-09-27", "value": 0 },
    { "date": "2026-09-28", "value": 0 },
    { "date": "2026-09-29", "value": 3 },
    { "date": "2026-09-30", "value": 6 },
    { "date": "2026-10-01", "value": 6 },
    { "date": "2026-10-02", "value": 4 },
    { "date": "2026-10-03", "value": 0 },
    { "date": "2026-10-04", "value": 0 },
    { "date": "2026-10-05", "value": 6 },
    { "date": "2026-10-06", "value": 6 },
    { "date": "2026-10-07", "value": 0 },
    { "date": "2026-10-08", "value": 4 },
    { "date": "2026-10-09", "value": 6 },
    { "date": "2026-10-10", "value": 0 },
    { "date": "2026-10-11", "value": 0 },
    { "date": "2026-10-12", "value": 5 },
    { "date": "2026-10-13", "value": 5 },
    { "date": "2026-10-14", "value": 0 },
    { "date": "2026-10-15", "value": 3 },
    { "date": "2026-10-16", "value": 5 },
    { "date": "2026-10-17", "value": 0 },
    { "date": "2026-10-18", "value": 0 },
    { "date": "2026-10-19", "value": 3 },
    { "date": "2026-10-20", "value": 5 },
    { "date": "2026-10-21", "value": 0 },
    { "date": "2026-10-22", "value": 0 },
    { "date": "2026-10-23", "value": 0 },
    { "date": "2026-10-24", "value": 0 },
    { "date": "2026-10-25", "value": 4 },
    { "date": "2026-10-26", "value": 4 },
    { "date": "2026-10-27", "value": 5 },
    { "date": "2026-10-28", "value": 0 },
    { "date": "2026-10-29", "value": 5 },
    { "date": "2026-10-30", "value": 4 },
    { "date": "2026-10-31", "value": 0 },
    { "date": "2026-11-01", "value": 0 },
    { "date": "2026-11-02", "value": 2 },
    { "date": "2026-11-03", "value": 0 },
    { "date": "2026-11-04", "value": 4 },
    { "date": "2026-11-05", "value": 6 },
    { "date": "2026-11-06", "value": 0 },
    { "date": "2026-11-07", "value": 1 },
    { "date": "2026-11-08", "value": 0 },
    { "date": "2026-11-09", "value": 3 },
    { "date": "2026-11-10", "value": 0 },
    { "date": "2026-11-11", "value": 0 },
    { "date": "2026-11-12", "value": 6 },
    { "date": "2026-11-13", "value": 4 },
    { "date": "2026-11-14", "value": 0 },
    { "date": "2026-11-15", "value": 7 },
    { "date": "2026-11-16", "value": 13 },
    { "date": "2026-11-17", "value": 13 },
    { "date": "2026-11-18", "value": 5 },
    { "date": "2026-11-19", "value": 5 },
    { "date": "2026-11-20", "value": 13 },
    { "date": "2026-11-21", "value": 6 },
    { "date": "2026-11-22", "value": 7 },
    { "date": "2026-11-23", "value": 4 },
    { "date": "2026-11-24", "value": 14 },
    { "date": "2026-11-25", "value": 5 },
    { "date": "2026-11-26", "value": 12 },
    { "date": "2026-11-27", "value": 7 },
    { "date": "2026-11-28", "value": 3 },
    { "date": "2026-11-29", "value": 5 },
    { "date": "2026-11-30", "value": 5 },
    { "date": "2026-12-01", "value": 7 },
    { "date": "2026-12-02", "value": 13 },
    { "date": "2026-12-03", "value": 6 },
    { "date": "2026-12-04", "value": 13 },
    { "date": "2026-12-05", "value": 8 },
    { "date": "2026-12-06", "value": 4 },
    { "date": "2026-12-07", "value": 5 },
    { "date": "2026-12-08", "value": 11 },
    { "date": "2026-12-09", "value": 9 },
    { "date": "2026-12-10", "value": 9 },
    { "date": "2026-12-11", "value": 12 }
  ]
}
```

## 合計と出どころ

セッションの起動を、手で起動したもの、自動処理、エージェントからの 3 つに分けます。

```gasho-ui
{
  "v": 1,
  "component": "traffic-card",
  "title": "セッションの起動",
  "source": "見本のデータ（gasho-daemon の記録の形）",
  "unit": "件",
  "channels": [
    { "id": "manual", "label": "手で起動" },
    { "id": "auto", "label": "自動処理" },
    { "id": "agent", "label": "エージェントから" }
  ],
  "ranges": [
    {
      "id": "day",
      "label": "日",
      "caption": "直近 14 日",
      "points": [
        {
          "label": "11/28",
          "values": { "manual": 4, "auto": 3, "agent": 3 }
        },
        {
          "label": "11/29",
          "values": { "manual": 5, "auto": 4, "agent": 3 }
        },
        {
          "label": "11/30",
          "values": { "manual": 6, "auto": 6, "agent": 5 }
        },
        {
          "label": "12/1",
          "values": { "manual": 4, "auto": 5, "agent": 4 }
        },
        {
          "label": "12/2",
          "values": { "manual": 4, "auto": 6, "agent": 6 }
        },
        {
          "label": "12/3",
          "values": { "manual": 5, "auto": 5, "agent": 5 }
        },
        {
          "label": "12/4",
          "values": { "manual": 5, "auto": 5, "agent": 8 }
        },
        {
          "label": "12/5",
          "values": { "manual": 4, "auto": 6, "agent": 6 }
        },
        {
          "label": "12/6",
          "values": { "manual": 4, "auto": 5, "agent": 7 }
        },
        {
          "label": "12/7",
          "values": { "manual": 6, "auto": 4, "agent": 9 }
        },
        {
          "label": "12/8",
          "values": { "manual": 7, "auto": 5, "agent": 10 }
        },
        {
          "label": "12/9",
          "values": { "manual": 6, "auto": 5, "agent": 11 }
        },
        {
          "label": "12/10",
          "values": { "manual": 5, "auto": 4, "agent": 10 }
        },
        {
          "label": "12/11",
          "values": { "manual": 5, "auto": 6, "agent": 12 }
        }
      ]
    },
    {
      "id": "week",
      "label": "週",
      "caption": "直近 12 週",
      "points": [
        {
          "label": "9/19〜",
          "values": { "manual": 48, "auto": 30, "agent": 11 }
        },
        {
          "label": "9/26〜",
          "values": { "manual": 48, "auto": 26, "agent": 16 }
        },
        {
          "label": "10/3〜",
          "values": { "manual": 46, "auto": 26, "agent": 23 }
        },
        {
          "label": "10/10〜",
          "values": { "manual": 47, "auto": 32, "agent": 22 }
        },
        {
          "label": "10/17〜",
          "values": { "manual": 42, "auto": 29, "agent": 33 }
        },
        {
          "label": "10/24〜",
          "values": { "manual": 39, "auto": 27, "agent": 32 }
        },
        {
          "label": "10/31〜",
          "values": { "manual": 34, "auto": 26, "agent": 42 }
        },
        {
          "label": "11/7〜",
          "values": { "manual": 34, "auto": 30, "agent": 49 }
        },
        {
          "label": "11/14〜",
          "values": { "manual": 41, "auto": 26, "agent": 47 }
        },
        {
          "label": "11/21〜",
          "values": { "manual": 40, "auto": 30, "agent": 53 }
        },
        {
          "label": "11/28〜",
          "values": { "manual": 32, "auto": 32, "agent": 61 }
        },
        {
          "label": "12/5〜",
          "values": { "manual": 40, "auto": 31, "agent": 60 }
        }
      ]
    }
  ]
}
```

## 金額

30 日のインフラの費用は 18,420 円で、前の 30 日の 16,450 円より増えました。

```gasho-ui
{
  "v": 1,
  "component": "earnings",
  "title": "インフラの費用",
  "source": "見本のデータ（請求の画面の数の形）",
  "currency": "JPY",
  "goodWhen": "down",
  "periods": [
    {
      "id": "7d",
      "label": "7 日",
      "comparison": "前の 7 日と比べて",
      "previous": 3980,
      "trend": [581, 425, 557, 480, 682, 631, 654],
      "trendLabels": ["12/5", "12/6", "12/7", "12/8", "12/9", "12/10", "12/11"],
      "sources": [
        { "id": "actions", "label": "GitHub Actions", "amount": 2310, "change": 18 },
        { "id": "workers", "label": "Cloudflare Workers", "amount": 1180, "change": 4 },
        { "id": "r2", "label": "R2", "amount": 520, "change": -3 }
      ]
    },
    {
      "id": "30d",
      "label": "30 日",
      "comparison": "前の 30 日と比べて",
      "previous": 16450,
      "trend": [546, 575, 445, 554, 428, 563, 603, 546, 666, 506, 652, 650, 638, 485, 606, 574, 731, 587, 712, 712, 603, 553, 755, 617, 641, 612, 707, 846, 668, 639],
      "sources": [
        { "id": "actions", "label": "GitHub Actions", "amount": 9870, "change": 24 },
        { "id": "workers", "label": "Cloudflare Workers", "amount": 5230, "change": 6 },
        { "id": "r2", "label": "R2", "amount": 2140, "change": -2 },
        { "id": "domain", "label": "ドメイン", "amount": 1180, "change": 0 }
      ]
    },
    {
      "id": "90d",
      "label": "90 日",
      "comparison": "前の 90 日と比べて",
      "previous": 44800,
      "trend": [2594, 3731, 2788, 3967, 3959, 4046, 3537, 4680, 3617, 4524, 4765, 4737, 4415],
      "sources": [
        { "id": "actions", "label": "GitHub Actions", "amount": 26100, "change": 15 },
        { "id": "workers", "label": "Cloudflare Workers", "amount": 15300, "change": 5 },
        { "id": "r2", "label": "R2", "amount": 6420, "change": 1 },
        { "id": "domain", "label": "ドメイン", "amount": 3540, "change": 0 }
      ]
    }
  ]
}
```

## 値動き

実在しない銘柄の、3 か月の日足です。

```gasho-ui
{
  "v": 1,
  "component": "candlestick-chart",
  "title": "見本の銘柄の日足",
  "source": "見本のデータ（実在の銘柄ではありません）",
  "symbol": "SMPL",
  "name": "見本の銘柄",
  "exchange": "見本",
  "currency": "JPY",
  "bars": [
    { "time": "2026-09-14", "open": 2402, "high": 2424, "low": 2380, "close": 2397, "volume": 887407 },
    { "time": "2026-09-15", "open": 2397, "high": 2413, "low": 2371, "close": 2394, "volume": 1036159 },
    { "time": "2026-09-16", "open": 2390, "high": 2448, "low": 2382, "close": 2429, "volume": 898627 },
    { "time": "2026-09-17", "open": 2429, "high": 2445, "low": 2424, "close": 2424, "volume": 1035391 },
    { "time": "2026-09-18", "open": 2429, "high": 2444, "low": 2396, "close": 2397, "volume": 933478 },
    { "time": "2026-09-21", "open": 2390, "high": 2438, "low": 2376, "close": 2418, "volume": 813562 },
    { "time": "2026-09-22", "open": 2413, "high": 2469, "low": 2392, "close": 2456, "volume": 959731 },
    { "time": "2026-09-23", "open": 2455, "high": 2456, "low": 2407, "close": 2421, "volume": 1098365 },
    { "time": "2026-09-24", "open": 2417, "high": 2461, "low": 2409, "close": 2456, "volume": 1169311 },
    { "time": "2026-09-25", "open": 2462, "high": 2467, "low": 2447, "close": 2454, "volume": 946496 },
    { "time": "2026-09-28", "open": 2447, "high": 2494, "low": 2429, "close": 2476, "volume": 1263920 },
    { "time": "2026-09-29", "open": 2469, "high": 2506, "low": 2445, "close": 2495, "volume": 868649 },
    { "time": "2026-09-30", "open": 2489, "high": 2498, "low": 2440, "close": 2453, "volume": 1105961 },
    { "time": "2026-10-01", "open": 2459, "high": 2480, "low": 2435, "close": 2461, "volume": 939126 },
    { "time": "2026-10-02", "open": 2464, "high": 2485, "low": 2443, "close": 2471, "volume": 860296 },
    { "time": "2026-10-05", "open": 2479, "high": 2529, "low": 2468, "close": 2505, "volume": 1089227 },
    { "time": "2026-10-06", "open": 2502, "high": 2519, "low": 2483, "close": 2511, "volume": 947604 },
    { "time": "2026-10-07", "open": 2510, "high": 2547, "low": 2484, "close": 2529, "volume": 1245099 },
    { "time": "2026-10-08", "open": 2528, "high": 2536, "low": 2516, "close": 2519, "volume": 1148361 },
    { "time": "2026-10-09", "open": 2516, "high": 2560, "low": 2514, "close": 2536, "volume": 1037696 },
    { "time": "2026-10-12", "open": 2541, "high": 2566, "low": 2512, "close": 2517, "volume": 1154715 },
    { "time": "2026-10-13", "open": 2520, "high": 2538, "low": 2516, "close": 2527, "volume": 1127333 },
    { "time": "2026-10-14", "open": 2524, "high": 2547, "low": 2501, "close": 2531, "volume": 963189 },
    { "time": "2026-10-15", "open": 2536, "high": 2548, "low": 2514, "close": 2545, "volume": 984855 },
    { "time": "2026-10-16", "open": 2537, "high": 2584, "low": 2514, "close": 2567, "volume": 1254082 },
    { "time": "2026-10-19", "open": 2562, "high": 2588, "low": 2557, "close": 2575, "volume": 823737 },
    { "time": "2026-10-20", "open": 2578, "high": 2593, "low": 2571, "close": 2585, "volume": 968300 },
    { "time": "2026-10-21", "open": 2577, "high": 2603, "low": 2550, "close": 2565, "volume": 1294282 },
    { "time": "2026-10-22", "open": 2560, "high": 2583, "low": 2552, "close": 2568, "volume": 997328 },
    { "time": "2026-10-23", "open": 2567, "high": 2603, "low": 2557, "close": 2585, "volume": 968060 },
    { "time": "2026-10-26", "open": 2591, "high": 2608, "low": 2575, "close": 2595, "volume": 1073181 },
    { "time": "2026-10-27", "open": 2596, "high": 2604, "low": 2587, "close": 2595, "volume": 960283 },
    { "time": "2026-10-28", "open": 2598, "high": 2603, "low": 2580, "close": 2599, "volume": 957112 },
    { "time": "2026-10-29", "open": 2593, "high": 2610, "low": 2578, "close": 2609, "volume": 903844 },
    { "time": "2026-10-30", "open": 2609, "high": 2636, "low": 2585, "close": 2617, "volume": 1205850 },
    { "time": "2026-11-02", "open": 2616, "high": 2643, "low": 2602, "close": 2620, "volume": 1220188 },
    { "time": "2026-11-03", "open": 2626, "high": 2644, "low": 2610, "close": 2640, "volume": 1203796 },
    { "time": "2026-11-04", "open": 2635, "high": 2656, "low": 2609, "close": 2642, "volume": 1046000 },
    { "time": "2026-11-05", "open": 2648, "high": 2688, "low": 2647, "close": 2669, "volume": 834670 },
    { "time": "2026-11-06", "open": 2664, "high": 2682, "low": 2637, "close": 2657, "volume": 1295728 },
    { "time": "2026-11-09", "open": 2662, "high": 2700, "low": 2640, "close": 2678, "volume": 1099695 },
    { "time": "2026-11-10", "open": 2676, "high": 2699, "low": 2656, "close": 2674, "volume": 974625 },
    { "time": "2026-11-11", "open": 2681, "high": 2697, "low": 2659, "close": 2688, "volume": 875797 },
    { "time": "2026-11-12", "open": 2686, "high": 2688, "low": 2645, "close": 2662, "volume": 1163182 },
    { "time": "2026-11-13", "open": 2669, "high": 2722, "low": 2651, "close": 2710, "volume": 872576 },
    { "time": "2026-11-16", "open": 2706, "high": 2707, "low": 2679, "close": 2687, "volume": 1020492 },
    { "time": "2026-11-17", "open": 2688, "high": 2742, "low": 2668, "close": 2721, "volume": 897963 },
    { "time": "2026-11-18", "open": 2724, "high": 2736, "low": 2704, "close": 2716, "volume": 1029530 },
    { "time": "2026-11-19", "open": 2715, "high": 2723, "low": 2708, "close": 2712, "volume": 2315057 },
    { "time": "2026-11-20", "open": 2708, "high": 2722, "low": 2669, "close": 2686, "volume": 2240908 },
    { "time": "2026-11-23", "open": 2680, "high": 2684, "low": 2527, "close": 2552, "volume": 1836228 },
    { "time": "2026-11-24", "open": 2558, "high": 2571, "low": 2535, "close": 2538, "volume": 2663838 },
    { "time": "2026-11-25", "open": 2531, "high": 2537, "low": 2481, "close": 2499, "volume": 2380455 },
    { "time": "2026-11-26", "open": 2493, "high": 2513, "low": 2476, "close": 2493, "volume": 2636022 },
    { "time": "2026-11-27", "open": 2494, "high": 2514, "low": 2489, "close": 2500, "volume": 1845895 },
    { "time": "2026-11-30", "open": 2494, "high": 2514, "low": 2477, "close": 2507, "volume": 2495201 },
    { "time": "2026-12-01", "open": 2508, "high": 2568, "low": 2498, "close": 2567, "volume": 2131621 },
    { "time": "2026-12-02", "open": 2564, "high": 2589, "low": 2559, "close": 2575, "volume": 2798727 },
    { "time": "2026-12-03", "open": 2582, "high": 2595, "low": 2539, "close": 2561, "volume": 2788881 },
    { "time": "2026-12-04", "open": 2564, "high": 2612, "low": 2556, "close": 2591, "volume": 2303431 },
    { "time": "2026-12-07", "open": 2595, "high": 2652, "low": 2581, "close": 2634, "volume": 1073007 },
    { "time": "2026-12-08", "open": 2641, "high": 2690, "low": 2633, "close": 2670, "volume": 1115777 },
    { "time": "2026-12-09", "open": 2673, "high": 2689, "low": 2650, "close": 2679, "volume": 958479 },
    { "time": "2026-12-10", "open": 2685, "high": 2694, "low": 2657, "close": 2671, "volume": 1218379 },
    { "time": "2026-12-11", "open": 2673, "high": 2726, "low": 2669, "close": 2708, "volume": 943370 }
  ]
}
```

銘柄の名前（name）と取引所（exchange）を書かないと、見出しには記号だけが出ます。

```gasho-ui
{
  "v": 1,
  "component": "candlestick-chart",
  "title": "記号だけの銘柄の日足",
  "source": "見本のデータ（実在の銘柄ではありません）",
  "symbol": "SMPL",
  "currency": "JPY",
  "bars": [
    { "time": "2026-12-01", "open": 2508, "high": 2568, "low": 2498, "close": 2567, "volume": 2131621 },
    { "time": "2026-12-02", "open": 2564, "high": 2589, "low": 2559, "close": 2575, "volume": 2798727 },
    { "time": "2026-12-03", "open": 2582, "high": 2595, "low": 2539, "close": 2561, "volume": 2788881 },
    { "time": "2026-12-04", "open": 2564, "high": 2612, "low": 2556, "close": 2591, "volume": 2303431 },
    { "time": "2026-12-07", "open": 2595, "high": 2652, "low": 2581, "close": 2634, "volume": 1073007 },
    { "time": "2026-12-08", "open": 2641, "high": 2690, "low": 2633, "close": 2670, "volume": 1115777 },
    { "time": "2026-12-09", "open": 2673, "high": 2689, "low": 2650, "close": 2679, "volume": 958479 },
    { "time": "2026-12-10", "open": 2685, "high": 2694, "low": 2657, "close": 2671, "volume": 1218379 },
    { "time": "2026-12-11", "open": 2673, "high": 2726, "low": 2669, "close": 2708, "volume": 943370 }
  ]
}
```

## 表

クレートごとの試験を、所要時間の長い順に 24 行並べます。列の見出しで並べ替えられ、行が多いので検索と「さらに表示」も出ます。

```gasho-ui
{
  "v": 1,
  "component": "data-table",
  "title": "クレートごとの試験",
  "caption": "直近 14 日の CI・所要時間の長い順",
  "source": "見本のデータ（cargo test の結果の形）",
  "columns": [
    { "key": "crate", "label": "クレート", "type": "text", "primary": true },
    {
      "key": "tests",
      "label": "試験",
      "type": "number",
      "format": { "unit": "件" }
    },
    {
      "key": "seconds",
      "label": "所要時間",
      "type": "number",
      "format": { "style": "duration" }
    },
    {
      "key": "trend",
      "label": "14 日の所要時間",
      "type": "sparkline",
      "format": { "style": "duration" }
    },
    { "key": "change", "label": "前の週から", "type": "delta", "goodWhen": "down" }
  ],
  "rows": [
    {
      "crate": "protocol",
      "tests": 156,
      "seconds": 61,
      "trend": [59, 52, 55, 63, 55, 55, 60, 62, 63, 54, 54, 63, 54, 61],
      "change": 3
    },
    {
      "crate": "daemon-core",
      "tests": 21,
      "seconds": 91,
      "trend": [99, 94, 92, 88, 95, 95, 100, 97, 101, 101, 90, 93, 98, 91],
      "change": 1.2
    },
    {
      "crate": "session",
      "tests": 163,
      "seconds": 78,
      "trend": [68, 70, 67, 75, 70, 71, 77, 75, 73, 72, 73, 84, 74, 78],
      "change": 6.2
    },
    {
      "crate": "launch",
      "tests": 73,
      "seconds": 16,
      "trend": [1, 1, 14, 3, 7, 13, 6, 7, 4, 12, 17, 10, 6, 16],
      "change": 60
    },
    {
      "crate": "mcp",
      "tests": 191,
      "seconds": 91,
      "trend": [88, 81, 83, 85, 92, 84, 79, 92, 89, 90, 85, 94, 87, 91],
      "change": 6.1
    },
    {
      "crate": "visuals",
      "tests": 208,
      "seconds": 16,
      "trend": [7, 13, 3, 12, 16, 11, 9, 10, 5, 7, 7, 13, 6, 16],
      "change": -9.9
    },
    {
      "crate": "steps",
      "tests": 30,
      "seconds": 79,
      "trend": [82, 84, 85, 83, 83, 84, 83, 82, 86, 81, 85, 76, 77, 79],
      "change": -3.1
    },
    {
      "crate": "screen",
      "tests": 123,
      "seconds": 67,
      "trend": [51, 61, 52, 53, 63, 58, 63, 55, 56, 59, 58, 63, 64, 67],
      "change": 5.2
    },
    {
      "crate": "senju",
      "tests": 39,
      "seconds": 68,
      "trend": [61, 67, 61, 60, 62, 58, 61, 71, 72, 60, 60, 59, 73, 68],
      "change": 7.7
    },
    {
      "crate": "beta",
      "tests": 50,
      "seconds": 62,
      "trend": [44, 54, 47, 57, 55, 50, 46, 55, 52, 55, 55, 48, 62, 62],
      "change": 10.2
    },
    {
      "crate": "automations",
      "tests": 84,
      "seconds": 66,
      "trend": [58, 56, 65, 62, 66, 56, 61, 63, 64, 63, 70, 65, 67, 66],
      "change": 8
    },
    {
      "crate": "reactions",
      "tests": 33,
      "seconds": 80,
      "trend": [69, 75, 71, 78, 84, 79, 78, 74, 72, 83, 83, 76, 78, 80],
      "change": 2.2
    },
    {
      "crate": "accounts",
      "tests": 220,
      "seconds": 12,
      "trend": [1, 5, 1, 9, 9, 7, 10, 15, 13, 9, 14, 6, 5, 12],
      "change": 76.2
    },
    {
      "crate": "antigravity",
      "tests": 191,
      "seconds": 94,
      "trend": [82, 90, 86, 86, 94, 82, 87, 95, 92, 82, 92, 88, 87, 94],
      "change": 3.8
    },
    {
      "crate": "codex",
      "tests": 106,
      "seconds": 84,
      "trend": [75, 86, 82, 85, 84, 80, 84, 81, 79, 78, 83, 77, 84, 84],
      "change": -1.7
    },
    {
      "crate": "claude",
      "tests": 168,
      "seconds": 58,
      "trend": [54, 54, 62, 52, 59, 62, 62, 53, 51, 51, 52, 58, 62, 58],
      "change": -4.9
    },
    {
      "crate": "qwen",
      "tests": 58,
      "seconds": 72,
      "trend": [70, 80, 76, 67, 75, 76, 69, 79, 81, 74, 81, 77, 76, 72],
      "change": 5.3
    },
    {
      "crate": "transcript",
      "tests": 226,
      "seconds": 34,
      "trend": [33, 30, 39, 37, 41, 40, 37, 43, 42, 37, 37, 42, 40, 34],
      "change": 7
    },
    {
      "crate": "release",
      "tests": 15,
      "seconds": 25,
      "trend": [21, 16, 26, 26, 27, 19, 17, 19, 20, 24, 16, 28, 28, 25],
      "change": 5.3
    },
    {
      "crate": "update",
      "tests": 38,
      "seconds": 9,
      "trend": [4, 7, 10, 2, 12, 11, 13, 1, 4, 10, 7, 11, 5, 9],
      "change": -20.3
    },
    {
      "crate": "control",
      "tests": 90,
      "seconds": 38,
      "trend": [38, 33, 40, 31, 34, 36, 34, 44, 41, 44, 44, 41, 43, 38],
      "change": 19.9
    },
    {
      "crate": "machine",
      "tests": 199,
      "seconds": 65,
      "trend": [72, 68, 67, 65, 67, 71, 72, 65, 73, 63, 65, 69, 65, 65],
      "change": -3.5
    },
    {
      "crate": "pins",
      "tests": 228,
      "seconds": 55,
      "trend": [55, 53, 60, 56, 63, 53, 54, 61, 61, 67, 65, 62, 59, 55],
      "change": 9.1
    },
    {
      "crate": "mock-agents",
      "tests": 217,
      "seconds": 10,
      "trend": [13, 7, 13, 11, 13, 17, 16, 19, 19, 12, 17, 17, 15, 10],
      "change": 21.1
    }
  ],
  "defaultSort": { "key": "seconds", "dir": "desc" }
}
```

## 図にできないブロック

最後の 1 つは、数を文字列で書いた、形の誤ったブロックです。図にはならず、理由が出ます。

```gasho-ui
{
  "component": "funnel-chart",
  "title": "Issue からマージまで（形の誤った見本）",
  "source": "見本のデータ（起票の数を、わざと文字列で書いています）",
  "stages": [
    { "label": "起票", "value": "120" },
    { "label": "PR を出した", "value": 96 },
    { "label": "マージ", "value": 64 }
  ]
}
```

以上で、図の見本は終わりです。
