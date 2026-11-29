# RCAEval catalog fixtures

One Backstage `catalog-info.yaml` per RCAEval application. `scripts/eval/rcaeval_export.py` installs each one under `data/fixtures/<name>/` as its own git repository with one commit, so no dependency gets a date after the 2024 incidents (see `docs/EVIDENCE.md`, lane O).

The dependencies come from each application's public source, never from RCAEval telemetry. A component is listed when RCAEval's metrics name it. `istio-init`, an init container in the Train Ticket metrics, is left out.

## online-boutique

This is a copy of `data/fixtures/online-boutique/catalog-info.yaml`, the catalog that every RE2-OB result so far used. It has 11 components and 15 edges, from the Online Boutique architecture (https://github.com/GoogleCloudPlatform/microservices-demo, README "Architecture").

## train-ticket

There are 68 components and 156 edges. `derive.py` writes them from Train Ticket v0.2.1 (https://github.com/FudanSELab/train-ticket, tag `v0.2.1`, commit 350f62000e6658e0e543730580c599d8558253e7). That release has `ts-food-map-service` and `ts-ticketinfo-service`, which RCAEval's metrics name and the 1.0 line removed. It also has `ts-delivery-service`, which RCAEval did not deploy.

A service depends on each deployed component whose host name appears in its own sources or config:

- `http://ts-x-service:port` in Java, Python and JavaScript clients.
- `ts-x-mongo` and `ts-x-mysql` in Spring and service config.
- The nginx upstreams of `ts-ui-dashboard`, the gateway, in `nginx.conf`.

Tests are skipped. To regenerate the file, write the deployed names, one per line, then run this command:

```
python3 scripts/eval/fixtures/train-ticket/derive.py --checkout train-ticket --names names.txt > scripts/eval/fixtures/train-ticket/catalog-info.yaml
```

`ts-food-mysql` is in the metrics, but no v0.2.1 service names it, so it has no edges. `ts-food-service` uses `ts-food-mongo`.

## sock-shop

There are 15 components and 16 edges, written by hand from Sock Shop (https://github.com/microservices-demo). These are the sources for each edge:

- `front-end` depends on `catalogue`, `carts`, `orders` and `user`. Source: `front-end/api/endpoints.js` at 52dee656.
- `front-end` depends on `session-db`, its Redis session store. Source: `front-end/config.js`.
- `orders` depends on `user` (address, customer and card) and on `carts` (items). It reads these from the links in the order request. Source: `orders/.../controllers/OrdersController.java` at 546a10c9.
- `orders` depends on `payment` and `shipping`. Source: `OrdersConfigurationProperties.java`.
- `orders` depends on `orders-db`. Source: `orders/src/main/resources/application.properties`.
- `carts` depends on `carts-db`. Source: `carts/src/main/resources/application.properties`.
- `catalogue` depends on `catalogue-db`. Source: the DSN default in `catalogue/cmd/cataloguesvc/main.go`.
- `user` depends on `user-db`. Source: `MONGO_HOST` in `microservices-demo/deploy/kubernetes/complete-demo.yaml` at 9dff06fa.
- `shipping` and `queue-master` depend on `rabbitmq`. Source: `spring.rabbitmq.host` in each service's `application.properties`.
- `rabbitmq-exporter` depends on `rabbitmq`. It runs in the rabbitmq pod and scrapes it. Source: `complete-demo.yaml`.
