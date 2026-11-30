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

## otel-demo

There are 21 components and 36 edges, written by hand for ITBench-Lite (`scripts/eval/itbench_export.py`), which ran the OpenTelemetry demo 2.1.3 (its spans carry `service.version` 2.1.3). The sources are from https://github.com/open-telemetry/opentelemetry-demo, tag `2.1.3`, commit 91356a39d5a0dc601317b55339b7abfafd91b481. A component is listed when the ITBench telemetry names it, so `grafana`, `jaeger`, `prometheus` and `opensearch` are left out. `flagd-ui` runs in the `flagd` pod in the ITBench deployment, so it is part of `flagd`. These are the sources for each edge:

- `frontend-proxy` depends on `frontend`, `image-provider`, `flagd`, `load-generator` (the Locust web UI at `/loadgen/`) and `otel-collector` (browser OTLP at `/otlp-http/`). Source: the clusters of `src/frontend-proxy/envoy.tmpl.yaml` and their hosts in `.env` (`FRONTEND_HOST`, `IMAGE_PROVIDER_HOST`, `FLAGD_HOST`, `LOCUST_WEB_HOST`, `OTEL_COLLECTOR_HOST`).
- `frontend` depends on `ad`, `cart`, `checkout`, `currency`, `product-catalog`, `recommendation`, `shipping` and `flagd`. Source: the `*_ADDR` and `FLAGD_HOST` variables of `frontend` in `docker-compose.yml`.
- `checkout` depends on `cart`, `currency`, `email`, `payment`, `product-catalog`, `shipping`, `kafka` and `flagd`. Source: the variables of `checkout` in `docker-compose.yml`.
- `cart` depends on `valkey-cart` (`VALKEY_ADDR`) and `flagd`. Source: `docker-compose.yml`.
- `recommendation` depends on `product-catalog` and `flagd`. Source: `docker-compose.yml`.
- `shipping` depends on `quote`. Source: `QUOTE_ADDR` in `docker-compose.yml` and `src/shipping/src/shipping_service/quote.rs`.
- `accounting` depends on `kafka` (`KAFKA_ADDR`) and `postgresql` (`DB_CONNECTION_STRING`). Source: `docker-compose.yml`.
- `fraud-detection` depends on `kafka` and `flagd`. Source: `docker-compose.yml`.
- `ad`, `email`, `payment` and `product-catalog` depend on `flagd`. Source: `FLAGD_HOST` of each in `docker-compose.yml`.
- `load-generator` depends on `frontend-proxy` (`LOCUST_HOST=http://${FRONTEND_PROXY_ADDR}` in `.env`) and `flagd`. Source: `docker-compose.yml` and `src/load-generator/locustfile.py`.

`currency`, `quote`, `image-provider`, `flagd`, `kafka`, `postgresql`, `valkey-cart` and `otel-collector` have no edges. The collector's receivers reach `frontend-proxy` and `postgresql` to monitor them; those are monitoring paths, not request paths, so they are left out.

## openrca-bank, openrca-telecom, openrca-market-cloudbed-1, openrca-market-cloudbed-2

Unlike the fixtures above, these come from telemetry: OpenRCA's systems have no public source. `scripts/eval/openrca_export.py catalog` writes each one, and its header comment states the days read and the rules. A component depends on another when at least 10 of its spans have a child span of the other. The days read hold no labelled failure (Bank 2021_03_05, Telecom 2020_04_20). Market has no such day, so its two days are read without the spans within 5 minutes before to 30 minutes after any failure. Telecom adds the node each Redis and Docker component runs on, from `AppTelecomDeploymentList.xlsx` in OpenRCA's Google Drive folder. Market groups pods by service (`adservice-2` and `adservice2-0` are `adservice`). A service depends on its pods, and a pod depends on the node that `metric_container.csv` names for it (`node-5.adservice-2`). The 14 Market service edges equal those of `online-boutique` above. The one edge they lack is `cartservice -> redis`, because no span is written for Redis.

`client` is not an OpenRCA component and has no telemetry. It stands for the system's users. The incident opens on it, and it depends on every component that nothing else calls, so every component is in scope.

## hotel-reservation

There are 18 components and 25 edges, written by hand for SREGym (`scripts/eval/sregym_export.py`), which deploys DeathStarBench's Hotel Reservation from its `SREGym-applications` submodule (https://github.com/SREGym/SREGym-applications, commit 647cd5584632460c260019f85ab008b64a799ad3, directory `hotelReservation`). A component is one Deployment in `hotelReservation/kubernetes`; `jaeger` is left out, because SREGym replaces it with its own collector. These are the sources for each edge:

- `frontend` depends on `search`, `profile`, `recommendation`, `user` and `reservation`. Source: the `init*Client("srv-...")` calls in `services/frontend/server.go`.
- `search` depends on `geo` and `rate`. Source: `initGeoClient("srv-geo")` and `initRateClient("srv-rate")` in `services/search/server.go`.
- `geo`, `profile`, `rate`, `recommendation`, `reservation` and `user` each depend on their MongoDB (`mongodb-geo`, `mongodb-profile`, `mongodb-rate`, `mongodb-recommendation`, `mongodb-reservation`, `mongodb-user`). Source: the `*MongoAddress` keys of `config.json`, read in each `cmd/<service>/main.go`.
- `profile`, `rate` and `reservation` depend on `memcached-profile`, `memcached-rate` and `memcached-reserve`. Source: the `*MemcAddress` keys of `config.json`, read in `cmd/profile`, `cmd/rate` and `cmd/reservation`.
- The eight services depend on `consul`, the service registry their gRPC clients resolve `srv-*` names through. Source: `consulAddress` in `config.json` and `registry.NewClient` in each `cmd/<service>/main.go`.

`consul`, the three memcached and the six MongoDB components have no edges.
