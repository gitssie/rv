"""Karing controller HTTP proxy. The phone discovers and supplies its secret."""
import json
from contextlib import closing
from urllib.parse import quote


class KaringClient:
    def __init__(self, device):
        self._http = device._http

    def request(self, method, path, body=None, *, params=None):
        response = self._http.request(method, "/api/karing/" + path.lstrip("/"), body, params=params)
        return response.json() if response.content else None

    def request_raw(self, method, path, body=None, **options):
        """Preserve binary bodies, status and headers of arbitrary controller routes."""
        return self._http.raw(method, "/api/karing/" + path.lstrip("/"), body, **options)

    def stream(self, method, path, body=None, **options):
        """Context-managed raw controller stream, including future controller routes."""
        return self._http.stream(method, "/api/karing/" + path.lstrip("/"), body,
                                 check_status=False, **options)

    def traffic_stream(self):
        return self._http.iter_json("/api/karing/traffic")

    def logs_stream(self, level="info"):
        return self._http.iter_json("/api/karing/logs", params={"level": level})

    def version(self):
        return self.request("GET", "version")

    def traffic(self):
        with closing(self._http.iter_json("/api/karing/traffic")) as records:
            return next(records)

    def get_configs(self):
        return self.request("GET", "configs")

    def put_configs(self, config):
        return self.request("PUT", "configs", config)

    def patch_configs(self, patch):
        return self.request("PATCH", "configs", patch)

    def set_routing_mode(self, mode):
        if mode not in ("rule", "global", "direct"):
            raise ValueError("mode must be rule, global, or direct")
        return self.patch_configs({"mode": mode})

    def get_proxies(self):
        return self.request("GET", "proxies")

    def get_proxy(self, group_name):
        return self.request("GET", "proxies/" + quote(group_name, safe=""))

    def put_proxy(self, group_name, node_name):
        return self.request("PUT", "proxies/" + quote(group_name, safe=""), {"name": node_name})

    def proxy_delay(self, node_name):
        result = self.request("GET", "proxies/" + quote(node_name, safe="") + "/delay",
                              params={"url": "https://www.gstatic.com/generate_204", "timeout": 5000})
        return result["delay"]

    def get_connections(self):
        result = self.request("GET", "connections")
        return result["connections"] if isinstance(result, dict) else result

    def delete_connections(self):
        return self.request("DELETE", "connections")

    def delete_connection(self, conn_id):
        return self.request("DELETE", "connections/" + quote(conn_id, safe=""))

    def get_rules(self):
        result = self.request("GET", "rules")
        return result["rules"] if isinstance(result, dict) else result

    def get_providers(self):
        return self.request("GET", "providers/proxies")

    def get_provider(self, provider_name):
        return self.request("GET", "providers/proxies/" + quote(provider_name, safe=""))

    def provider_health_check(self, provider_name):
        return self.request("GET", "providers/proxies/" + quote(provider_name, safe="") + "/healthcheck")

    def put_provider(self, provider_name, node_name):
        raise NotImplementedError("The current raw proxy has no provider-selection operation")

    def dns_query(self, domain, record_type="A"):
        return self.request("GET", "dns/query", params={"name": domain, "type": record_type})

    def get_logs(self, lines=100):
        if lines <= 0:
            raise ValueError("lines must be positive")
        result = []
        with closing(self._http.iter_json("/api/karing/logs", params={"level": "info"})) as records:
            for record in records:
                result.append(json.dumps(record, ensure_ascii=False))
                if len(result) >= lines:
                    break
        return "\n".join(result)

    def test_and_failover(self, group_name, threshold_ms=300, max_fail=2):
        raise NotImplementedError("The current server proxies Karing without automatic failover")


def enable_karing(device):
    return device.karing
