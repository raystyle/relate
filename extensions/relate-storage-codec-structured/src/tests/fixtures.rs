//! The ontologies and folders the tests share: a docker-compose file and
//! an npm package, a CSV shop, and a `.env` beside a `CODEOWNERS`.

use super::*;

pub(super) const COMPOSE: &str = "\
# services
services:
  web:
    image: nginx:1.25 # pinned
    ports:
      - \"80:80\"
      - \"443:443\"
    depends_on: [db]
  db:
    image: postgres
";

pub(super) const PACKAGE: &str = r#"{
  "name": "web",
  "version": "1.0.0",
  "keywords": ["a", "b"],
  "dependencies": {"react": "^18.0.0", "left-pad": "1.3.0"}
}
"#;

pub(super) fn compose_and_npm() -> CodecOntology {
    let s = |name: &str| json!({"name": name});
    let at = |name: &str, path: &str| json!({"name": name, "custom": {"relate": {"path": path}}});
    let col = |c: &str| json!({"column": c});
    ontology(
        json!({
            "service": {"labels": {"identifier": "Service"},
                "properties": {"name": {"type": "STRING"}, "image": {"type": "STRING"}, "file": {"type": "STRING"}}},
            "port": {"labels": {"identifier": "Port"},
                "properties": {"service": {"type": "STRING"}, "position": {"type": "INTEGER"}, "mapping": {"type": "STRING"}}},
            "package": {"labels": {"identifier": "Package"},
                "properties": {"path": {"type": "STRING"}, "name": {"type": "STRING"},
                    "version": {"type": "STRING"}, "keywords": {"type": "LIST<STRING>"}}},
            "dependency": {"labels": {"identifier": "Dependency"},
                "properties": {"name": {"type": "STRING"}, "range": {"type": "STRING"}}}
        }),
        json!({
            "exposes": {"type": "EXPOSES", "from": {"node": "service"}, "to": {"node": "port"}},
            "depends_on": {"type": "DEPENDS_ON", "from": {"node": "service"}, "to": {"node": "service"}},
            "requires": {"type": "REQUIRES", "from": {"node": "package"}, "to": {"node": "dependency"}}
        }),
        json!({
            "services": {"source": "local", "columns": [at("name", "$key(0)"), s("image"), at("file", "$file")],
                "custom": {"relate": {"files": "**/docker-compose.yml", "rows": "$.services.*"}}},
            "ports": {"source": "local", "columns": [at("service", "$key(0)"), at("position", "$index(1)"), at("mapping", "@")],
                "custom": {"relate": {"files": "**/docker-compose.yml", "rows": "$.services.*.ports[*]"}}},
            "depends": {"source": "local", "columns": [at("service", "$key(0)"), at("target", "@")],
                "custom": {"relate": {"files": "**/docker-compose.yml", "rows": "$.services.*.depends_on[*]"}}},
            "package": {"source": "local", "columns": [at("path", "$file"), s("name"), s("version"), s("keywords")],
                "custom": {"relate": {"files": "**/package.json"}}},
            "deps": {"source": "local", "columns": [at("package", "$file"), at("name", "$key(0)"), at("range", "@")],
                "custom": {"relate": {"files": "**/package.json", "rows": "$.dependencies.*"}}}
        }),
        json!([
            {"type": "NODE", "node": "service", "table": "services", "identifying_properties": ["name"],
                "properties": {"name": col("name"), "image": col("image"), "file": col("file")}},
            {"type": "NODE", "node": "port", "table": "ports", "identifying_properties": ["service", "position"],
                "properties": {"service": col("service"), "position": col("position"), "mapping": col("mapping")}},
            {"type": "NODE", "node": "package", "table": "package", "identifying_properties": ["path"], "mode": "MERGE", "id": "package",
                "properties": {"path": col("path"), "name": col("name"), "version": col("version"), "keywords": col("keywords")}},
            {"type": "NODE", "node": "dependency", "table": "deps", "identifying_properties": ["name"], "depends_on": "package",
                "properties": {"name": col("name"), "range": col("range")}},
            {"type": "RELATIONSHIP", "relationship": "exposes", "table": "ports",
                "from_node_identifier": [{"node_property": "name", "relationship_column": "service"}],
                "to_node_identifier": [{"node_property": "service", "relationship_column": "service"}, {"node_property": "position", "relationship_column": "position"}]},
            {"type": "RELATIONSHIP", "relationship": "depends_on", "table": "depends",
                "from_node_identifier": [{"node_property": "name", "relationship_column": "service"}],
                "to_node_identifier": [{"node_property": "name", "relationship_column": "target"}]},
            {"type": "RELATIONSHIP", "relationship": "requires", "table": "deps",
                "from_node_identifier": [{"node_property": "path", "relationship_column": "package"}],
                "to_node_identifier": [{"node_property": "name", "relationship_column": "name"}]}
        ]),
    )
}

pub(super) const WEB: &str = "docker-compose.yml#$.services['web']";
pub(super) const DB: &str = "docker-compose.yml#$.services['db']";
pub(super) const PKG: &str = "web/package.json#$";

pub(super) fn files() -> Vec<FolderFile> {
    vec![
        file("docker-compose.yml", COMPOSE),
        file("web/package.json", PACKAGE),
        file("README.md", "not mapped: {"),
    ]
}

pub(super) fn shop() -> CodecOntology {
    let cols = |names: &[&str]| -> Value { names.iter().map(|n| json!({"name": n})).collect() };
    let col = |c: &str| json!({"column": c});
    ontology(
        json!({
            "customer": {"labels": {"identifier": "Customer"},
                "properties": {"id": {"type": "INTEGER"}, "name": {"type": "STRING"}}},
            "order": {"labels": {"identifier": "Order"},
                "properties": {"id": {"type": "STRING"}, "total": {"type": "FLOAT"}}},
            "product": {"labels": {"identifier": "Product"},
                "properties": {"sku": {"type": "STRING"}, "title": {"type": "STRING"}}}
        }),
        json!({
            "placed": {"type": "PLACED", "from": {"node": "customer"}, "to": {"node": "order"}},
            "contains": {"type": "CONTAINS", "from": {"node": "order"}, "to": {"node": "product"},
                "properties": {"qty": {"type": "INTEGER"}}}
        }),
        json!({
            "customers": {"source": "local", "columns": cols(&["id", "name"]),
                "custom": {"relate": {"files": "**/customers.csv"}}},
            "orders.csv": {"source": "local", "columns": cols(&["id", "customer", "total"])},
            "products.csv": {"source": "local", "columns": cols(&["sku", "title"])},
            "order_items.csv": {"source": "local", "columns": cols(&["order", "sku", "qty"])}
        }),
        json!([
            {"type": "NODE", "node": "customer", "table": "customers", "identifying_properties": ["id"],
                "properties": {"id": col("id"), "name": col("name")}},
            {"type": "NODE", "node": "order", "table": "orders.csv", "identifying_properties": ["id"],
                "properties": {"id": col("id"), "total": col("total")}},
            {"type": "NODE", "node": "product", "table": "products.csv", "identifying_properties": ["sku"],
                "properties": {"sku": col("sku"), "title": col("title")}},
            {"type": "RELATIONSHIP", "relationship": "placed", "table": "orders.csv",
                "from_node_identifier": [{"node_property": "id", "relationship_column": "customer"}],
                "to_node_identifier": [{"node_property": "id", "relationship_column": "id"}]},
            {"type": "RELATIONSHIP", "relationship": "contains", "table": "order_items.csv",
                "from_node_identifier": [{"node_property": "id", "relationship_column": "order"}],
                "to_node_identifier": [{"node_property": "sku", "relationship_column": "sku"}],
                "properties": {"qty": col("qty")}}
        ]),
    )
}

pub(super) const CUSTOMERS: &str = "id,name\n1,Ada\n2,\"Lovelace, Bob\"\n";
pub(super) const ORDERS: &str = "id,customer,total\n0012,1,9.5\n0013,,3\n0014,2,1e2\n";
pub(super) const PRODUCTS: &str = "sku,title\np-1,Pen\np-2,Ink\n";
pub(super) const ITEMS: &str = "order,sku,qty\n0012,p-1,2\n0012,p-2,1\n0014,p-2,5\n";

pub(super) fn shop_files(orders: &str, items: &str) -> Vec<FolderFile> {
    vec![
        file("eu/customers.csv", CUSTOMERS),
        file("orders.csv", orders),
        file("products.csv", PRODUCTS),
        file("order_items.csv", items),
    ]
}

pub(super) fn env_and_owners() -> CodecOntology {
    ontology(
        json!({
            "var": {"labels": {"identifier": "EnvVar"},
                "properties": {"name": {"type": "STRING"}, "value": {"type": "STRING"}}},
            "rule": {"labels": {"identifier": "OwnerRule"},
                "properties": {"pattern": {"type": "STRING"}, "owners": {"type": "STRING"}}}
        }),
        json!({}),
        json!({
            "env": {"source": "local", "columns": [{"name": "key"}, {"name": "value"}],
                "custom": {"relate": {"files": ".env", "format": "lines", "template": "{key}={value}", "skip": "#*"}}},
            "owners": {"source": "local", "columns": [{"name": "pattern"}, {"name": "owners"}],
                "custom": {"relate": {"files": "CODEOWNERS", "format": "lines", "template": "{pattern} {owners}", "skip": "#*"}}}
        }),
        json!([
            {"type": "NODE", "node": "var", "table": "env",
                "properties": {"name": {"column": "key"}, "value": {"column": "value"}}, "identifying_properties": ["name"]},
            {"type": "NODE", "node": "rule", "table": "owners",
                "properties": {"pattern": {"column": "pattern"}, "owners": {"column": "owners"}}, "identifying_properties": ["pattern"]}
        ]),
    )
}

pub(super) const ENV: &str =
    "# database\r\nDB_URL=postgres://x?a=b\r\n\r\nEMPTY=\r\n# NOT=a row\r\njust text\r\n";
pub(super) const OWNERS: &str = "# owners\n*.rs @rust-team @core\n/docs/ @docs\n\n";
