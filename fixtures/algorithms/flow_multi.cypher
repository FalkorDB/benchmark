// flow_multi: two sources, two sinks via middle node
// nodes=5 edges=4; multi maxFlow=10; single s1->t1 maxFlow=5
CREATE
  (s1:AlgoNode {algo_id: 1}),
  (s2:AlgoNode {algo_id: 2}),
  (m:AlgoNode {algo_id: 3}),
  (t1:AlgoNode {algo_id: 4}),
  (t2:AlgoNode {algo_id: 5}),
  (s1)-[:ALGO_LINK {bench_capacity: 5, bench_weight: 1, bench_cost: 1}]->(m),
  (s2)-[:ALGO_LINK {bench_capacity: 7, bench_weight: 1, bench_cost: 1}]->(m),
  (m)-[:ALGO_LINK {bench_capacity: 6, bench_weight: 1, bench_cost: 1}]->(t1),
  (m)-[:ALGO_LINK {bench_capacity: 4, bench_weight: 1, bench_cost: 1}]->(t2)
