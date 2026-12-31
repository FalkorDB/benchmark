// core: triangle + disconnected edge + isolate
// nodes=6 edges=4; WCC components=3; MSF forest_edges=3
// minimize total_weight=7 maximize total_weight=11; maxFlow(1->3)=13
CREATE
  (a:AlgoNode {algo_id: 1}),
  (b:AlgoNode {algo_id: 2}),
  (c:AlgoNode {algo_id: 3}),
  (d:AlgoNode {algo_id: 4}),
  (e:AlgoNode {algo_id: 5}),
  (f:AlgoNode {algo_id: 6}),
  (a)-[:ALGO_LINK {bench_weight: 2, bench_cost: 2, bench_capacity: 10}]->(b),
  (b)-[:ALGO_LINK {bench_weight: 3, bench_cost: 3, bench_capacity: 5}]->(c),
  (a)-[:ALGO_LINK {bench_weight: 6, bench_cost: 1, bench_capacity: 8}]->(c),
  (d)-[:ALGO_LINK {bench_weight: 2, bench_cost: 4, bench_capacity: 7}]->(e)
