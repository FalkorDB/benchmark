// weighted_paths: cheap 2-hop vs expensive direct edge
// nodes=3 edges=3; weightProp bench_weight shortest weight=4 length=2
// costProp bench_cost shortest weight path prefers direct cost=1
CREATE
  (a:AlgoNode {algo_id: 1}),
  (b:AlgoNode {algo_id: 2}),
  (c:AlgoNode {algo_id: 3}),
  (a)-[:ALGO_LINK {bench_weight: 2, bench_cost: 9, bench_capacity: 1}]->(b),
  (b)-[:ALGO_LINK {bench_weight: 2, bench_cost: 9, bench_capacity: 1}]->(c),
  (a)-[:ALGO_LINK {bench_weight: 10, bench_cost: 1, bench_capacity: 1}]->(c)
