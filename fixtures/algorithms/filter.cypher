// filter: AlgoNode/ALGO_LINK path plus Noise/NOISE_LINK distractors
// nodes=5 edges=5; filtered AlgoNode+ALGO_LINK: 3 nodes, 1 WCC, SPpaths length 2
CREATE
  (a:AlgoNode {algo_id: 1}),
  (b:AlgoNode {algo_id: 2}),
  (c:AlgoNode {algo_id: 3}),
  (n1:Noise {algo_id: 10}),
  (n2:Noise {algo_id: 11}),
  (a)-[:ALGO_LINK {bench_weight: 1, bench_cost: 1, bench_capacity: 1}]->(b),
  (b)-[:ALGO_LINK {bench_weight: 1, bench_cost: 1, bench_capacity: 1}]->(c),
  (a)-[:NOISE_LINK {bench_weight: 99, bench_cost: 99, bench_capacity: 99}]->(c),
  (n1)-[:NOISE_LINK {bench_weight: 1, bench_cost: 1, bench_capacity: 1}]->(n2),
  (a)-[:ALGO_LINK {bench_weight: 1, bench_cost: 1, bench_capacity: 1}]->(n1)
