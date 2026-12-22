# Example: the Stack Overflow graph from public Parquet

The MotherDuck open dataset holds the May 2023 Stack Overflow dump as Parquet
files with plain column names (`Id`, `OwnerUserId`, ...). `relate import`
reads them as they are: a [mapping](../spec.md#parquet-column-mapping) names the
header cell a column becomes, and only the mapped columns are imported (a bare
name reads that column with its own Parquet type), so there is no conversion
step and the timestamp columns import as datetimes.

| File | Rows | Size |
| --- | --- | --- |
| `tags.parquet` | 64 465 | 1.6 MB |
| `users.parquet` | 19 942 787 | 734 MB |
| `posts.parquet` | 58 329 356 | 4.0 GB |
| `post_links.parquet` | 8 666 593 | 164 MB |
| `badges.parquet`, `votes.parquet`, `comments.parquet` | 48 M, 228 M, 88 M | 518 MB, 2.2 GB, 6.9 GB |

Download once (a URL is fetched again for every group that names it, and
`posts.parquet` feeds four groups); `https` URLs work as well, and so do
presigned ones:

```bash
mkdir -p source && cd source
B=http://us-prd-motherduck-open-datasets.s3.us-east-1.amazonaws.com/stackoverflow/parquet/2023-05
for f in tags users posts post_links; do curl -fO "$B/$f.parquet"; done   # or: aws s3 cp s3://us-prd-motherduck-open-datasets/stackoverflow/parquet/2023-05/$f.parquet .
cd ..
```

The shape: `Tag`, `User` and `Post` nodes; `ASKED` (user to post), `ANSWERED`
(answer to question), `ACCEPTED` (accepted answer to question), `WIKI_POST`
(tag to its wiki post) and `LINKED` (post to related post). A row whose
endpoint is empty (a question has no `ParentId`, an old post no `OwnerUserId`)
is a bad row, so the run uses `--on-error skip`; the report counts them.

```bash
relate import -d ./stackoverflow --on-error skip --pretty \
  --nodes 'Tag={uuid:ID(Tag)=Id; name=TagName; count=Count},source/tags.parquet' \
  --nodes 'User={uuid:ID(User)=Id; reputation=Reputation; display_name=DisplayName; created_at=CreationDate; last_access=LastAccessDate; views=Views; up_votes=UpVotes; down_votes=DownVotes},source/users.parquet' \
  --nodes 'Post={uuid:ID(Post)=Id; post_type=PostTypeId; created_at=CreationDate; last_activity=LastActivityDate; score=Score; view_count=ViewCount; body=Body; title=Title; tags=Tags; answer_count=AnswerCount; comment_count=CommentCount; favorite_count=FavoriteCount; content_license=ContentLicense},source/posts.parquet' \
  --relationships 'ASKED={:START_ID(User)=OwnerUserId; :END_ID(Post)=Id},source/posts.parquet' \
  --relationships 'ANSWERED={:START_ID(Post)=Id; :END_ID(Post)=ParentId},source/posts.parquet' \
  --relationships 'ACCEPTED={:START_ID(Post)=AcceptedAnswerId; :END_ID(Post)=Id},source/posts.parquet' \
  --relationships 'WIKI_POST={:START_ID(Tag)=Id; :END_ID(Post)=WikiPostId},source/tags.parquet' \
  --relationships 'LINKED={:START_ID(Post)=PostId; :END_ID(Post)=RelatedPostId; link_type=LinkTypeId},source/post_links.parquet'

relate -d ./stackoverflow "MATCH (u:User)-[:ASKED]->(q:Post)<-[:ANSWERED]-(a:Post) RETURN u.display_name, count(a) AS answers ORDER BY answers DESC LIMIT 5"
```

The run above reads 4.4 GB and writes 78 336 608 nodes (58 329 356 `Post`,
19 942 787 `User`, 64 465 `Tag`) and 110 452 345 relationships (57 470 213
`ASKED`, 34 681 205 `ANSWERED`, 11 973 349 `ACCEPTED`, 6 282 367 `LINKED`,
45 211 `WIKI_POST`). The counts match the files: `ANSWERED` is every non-null
`ParentId`, and `ASKED` and `ACCEPTED` are the non-null `OwnerUserId` and
`AcceptedAnswerId` less the few ids with no row (13 and 228). It took 5 min 17 s
on a laptop, with a peak of 8.9 GB resident memory, for a 5.5 GB store; the
report's `rejected.total` (73 266 781) counts the rows skipped for an empty
endpoint, and `--max-rows` lists them.

Each id column becomes a uniqueness constraint with its range index (`Tag(uuid)`, `User(uuid)`, `Post(uuid)`).
`badges`, `comments` and `votes` follow the same pattern, for example
`--nodes 'Badge={uuid:ID(Badge)=Id; name=Name; class=Class; tag_based=TagBased},source/badges.parquet'`
with `--relationships 'EARNED={:START_ID(User)=UserId; :END_ID(Badge)=Id},source/badges.parquet'`.

The same mappings as files work too: a `.csv` with the header cells on row 1
and the Parquet columns on row 2, listed before the Parquet file
(`--nodes Tag=tags_map.csv,source/tags.parquet`).
