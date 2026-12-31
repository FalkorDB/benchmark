// communities: two disjoint directed triangles (stable CDLP → 2 communities × 3)
// nodes=6 edges=6
CREATE
  (a:AlgoNode {algo_id: 1}),
  (b:AlgoNode {algo_id: 2}),
  (c:AlgoNode {algo_id: 3}),
  (d:AlgoNode {algo_id: 4}),
  (e:AlgoNode {algo_id: 5}),
  (f:AlgoNode {algo_id: 6}),
  (a)-[:ALGO_LINK {bench_weight: 1, bench_cost: 1, bench_capacity: 1}]->(b),
  (b)-[:ALGO_LINK {bench_weight: 1, bench_cost: 1, bench_capacity: 1}]->(c),
  (c)-[:ALGO_LINK {bench_weight: 1, bench_cost: 1, bench_capacity: 1}]->(a),
  (d)-[:ALGO_LINK {bench_weight: 1, bench_cost: 1, bench_capacity: 1}]->(e),
  (e)-[:ALGO_LINK {bench_weight: 1, bench_cost: 1, bench_capacity: 1}]->(f),
  (f)-[:ALGO_LINK {bench_weight: 1, bench_cost: 1, bench_capacity: 1}]->(d)
