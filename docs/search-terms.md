# What someone would search for

Queries a person might type when they have the problem Umbrachyx solves but
do not know its name. They guide the wording of the landing page
(`site/index.html`, `site/ja/index.html`), its description and
`site/llms.txt`: a page that never uses the words its reader searches with
is not found by them. Nothing here is a measured search volume; these are
the problem described in the reader's words.

## English

1. database that keeps history of every change
2. key value store with version history
3. who changed this value database audit trail
4. git for data in memory
5. branch and merge database changes
6. review AI agent database writes before production
7. stop an AI agent from writing to production database
8. human approval for AI agent changes
9. Redis compatible database with history
10. undo a bad write in Redis
11. MCP server database for AI agents
12. capability token for AI agent permissions database
13. temporal key value store

## Japanese

1. 変更履歴を持つ データベース
2. 誰が いつ 変更したか 記録 データベース
3. AI エージェント 本番 書き込み 防ぐ
4. AI エージェント 変更 承認 フロー
5. データ版の git ブランチ マージ
6. Redis 互換 履歴 付き
7. Redis 誤って上書き 戻す
8. キーバリューストア 履歴 差分
9. MCP 対応 データベース
10. 監査ログ インメモリ データベース

## What sets it apart

Two points, taken from what the README states and what has been measured on
the release machine. Rows where it loses are in the same tables in the
README ("Numbers so far") and in `docs/comparison.md`.

1. **Against Valkey and Redis: the history is how the data is held, not a log
   beside it.** Every change is kept with who made it, why and who approved
   it, and can be branched, diffed, merged and undone, while existing Redis
   clients still connect. Reading does not pay for it: while 50 clients write
   durably, a `GET` answers in tens of microseconds, about 26 times sooner
   than Valkey with every write synced. It is not faster everywhere (many
   writers at once, writes sent 64 at a time, and memory per write are rows
   where Valkey is ahead).
2. **Against Dolt and other "git for data" databases: an AI agent cannot
   write to production at all, by construction.** The capability token an
   agent holds names its branch; nothing it holds can write to `main` or
   approve, and what is approved is exactly the diff a person saw. Because
   it is held in memory, a diff of 10 changes between two commits took
   2.4 µs against Dolt's 306 µs on a million records. Dolt speaks SQL;
   Umbrachyx holds keys and values only.
