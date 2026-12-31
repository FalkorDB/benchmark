// chain: directed path 1->2->3->4->5
// nodes=5 edges=4; SPpaths 1->5 length 4; betweenness bridge scores nonzero
CREATE
  (a:AlgoNode {algo_id: 1}),
  (b:AlgoNode {algo_id: 2}),
  (c:AlgoNode {algo_id: 3}),
  (d:AlgoNode {algo_id: 4}),
  (e:AlgoNode {algo_id: 5}),
  (a)-[:ALGO_LINK {bench_weight: 1, bench_cost: 1, bench_capacity: 1}]->(b),
  (b)-[:ALGO_LINK {bench_weight: 1, bench_cost: 1, bench_capacity: 1}]->(c),
  (c)-[:ALGO_LINK {bench_weight: 1, bench_cost: 1, bench_capacity: 1}]->(d),
  (d)-[:ALGO_LINK {bench_weight: 1, bench_cost: 1, bench_capacity: 1}]->(e)
