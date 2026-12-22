UNWIND range(0,19) AS i CREATE (:Person {id: i, name: 'p' + toString(i % 7), age: 20 + (i % 5) * 5, city: 'c' + toString(i % 4)});
CREATE (:Person {id: 20, name: 'p0'});
UNWIND range(0,3) AS i CREATE (:City {id: i, name: 'c' + toString(i)});
UNWIND range(0,4) AS i CREATE (:Company {id: i, name: 'co' + toString(i % 3)});
MATCH (p:Person), (c:City) WHERE c.name = p.city CREATE (p)-[:LIVES_IN]->(c);
MATCH (a:Person), (b:Person) WHERE a.id < b.id AND (a.id * 7 + b.id * 3) % 5 = 0 CREATE (a)-[:KNOWS {since: 2000 + (a.id + b.id) % 20}]->(b);
MATCH (p:Person), (c:Company) WHERE p.id % 5 = c.id CREATE (p)-[:WORKS_AT {role: 'r' + toString(p.id % 2)}]->(c);
CREATE INDEX FOR (p:Person) ON (p.name);
CREATE INDEX FOR (p:Person) ON (p.id)
