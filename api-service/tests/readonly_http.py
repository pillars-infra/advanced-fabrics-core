"""Actual native API + synthetic TLS adapter QA; never a real cluster test."""
import argparse
import copy
import hashlib
import http.server
import json
import os
from pathlib import Path
import secrets
import socket
import ssl
import subprocess
import tempfile
import threading
import time
import urllib.error
import urllib.request


def free_port():
    with socket.socket() as sock:
        sock.bind(('127.0.0.1', 0))
        return sock.getsockname()[1]


def main():
    p = argparse.ArgumentParser()
    p.add_argument('--binary', default='api-service/target/debug/fabric-api')
    p.add_argument('--docker-image')
    a = p.parse_args()
    calls = []
    instance = {'metadata': {'uid': 'synthetic-existing', 'resourceVersion': '42', 'annotations': {}},
                'spec': {'mode': 'guarded-apply', 'applyEnabled': True, 'componentAPI': {'validitySeconds': 300}}}
    stamp = int(time.time())
    binding = dict(subject='fixture', run='probe-test', issued=stamp, expires=stamp+600,
                   policyUID='test-policy', nodeDigest=hashlib.sha256(b'synthetic').hexdigest())
    labels = {'advfab.org/subject':'fixture', 'advfab.org/hotcheck':'probe-test'}
    meta = dict(namespace='advfab-check-fixture', name='probe-test', labels=labels)
    policy = dict(metadata=dict(meta, uid='test-policy', resourceVersion='5', generation=1),
                  spec=dict(podSelector=dict(matchLabels=labels), destination={'class':'cluster'}, profile='balanced'),
                  status=dict(observedGeneration=1, profile='balanced', resolvedPods=[{'pod':'probe-test','node':'synthetic'}]))
    flow_id = hashlib.sha256(b'owned-test').hexdigest()
    flow = dict(binding, flowID=flow_id, generation=2, profile='fastest', observedAt=stamp, outcome='delivered')
    del flow['issued'], flow['expires']
    receipts = dict(metadata=dict(meta, uid='test-store', resourceVersion='1'), data={})
    receipt_path = '/api/v1/namespaces/advfab-check-fixture/configmaps/probe-test'
    policy_path = '/apis/networking.advfab.org/v1alpha1/namespaces/advfab-check-fixture/trafficpolicies/probe-test'
    mutations = []
    class Adapter(http.server.BaseHTTPRequestHandler):
        def log_message(self, *_): pass
        def do_GET(self):
            calls.append('GET')
            value = instance if '/advancedfabrics/' in self.path else {'ready': True, 'subjects': []}
            if self.path == policy_path: value = policy
            if self.path == receipt_path: value = receipts
            self.respond(value)
        def respond(self, value):
            body = json.dumps(value).encode()
            self.send_response(200); self.send_header('Content-Length', str(len(body))); self.end_headers(); self.wfile.write(body)
        def do_PATCH(self):
            if self.path == receipt_path:
                assert self.headers['Authorization'] == 'Bearer synthetic-producer'
                body = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
                assert set(body) == {'metadata','data'} and set(body['data']) == {flow_id}
                assert body['metadata'] == {'uid':'test-store','resourceVersion':'1'}
                assert json.loads(body['data'][flow_id]) == flow
                receipts['data'].update(body['data'])
                receipts['metadata']['resourceVersion'] = '2'
                self.respond(receipts)
                return
            if self.path not in [policy_path, policy_path+'?dryRun=All']:
                calls.append('PATCH'); self.send_error(403); return
            body = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
            assert set(body) == {'metadata','spec'} and set(body['spec']) == {'profile'}
            assert body['metadata']['resourceVersion'] == policy['metadata']['resourceVersion']
            value = copy.deepcopy(policy)
            value['metadata'].update(body['metadata'])
            value['spec'].update(body['spec'])
            value['metadata']['generation'] += 1
            value['metadata']['resourceVersion'] = str(int(value['metadata']['resourceVersion'])+1)
            value['status'].update(profile=value['spec']['profile'], observedGeneration=value['metadata']['generation'])
            if self.path == policy_path:
                mutations.append(value['spec']['profile'])
                policy.update(value)
            self.respond(value)
    with tempfile.TemporaryDirectory() as folder:
        root = Path(folder)
        def openssl(*args):
            subprocess.run(['openssl', *args], check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        openssl('req', '-x509', '-newkey', 'rsa:2048', '-nodes', '-keyout', str(root/'ca.key'), '-out', str(root/'ca.crt'), '-days', '1', '-subj', '/CN=Synthetic QA CA', '-addext', 'basicConstraints=critical,CA:TRUE', '-addext', 'keyUsage=critical,keyCertSign,cRLSign', '-addext', 'subjectKeyIdentifier=hash', '-addext', 'authorityKeyIdentifier=keyid:always')
        openssl('req', '-new', '-newkey', 'rsa:2048', '-nodes', '-keyout', str(root/'tls.key'), '-out', str(root/'tls.csr'), '-subj', '/CN=localhost')
        (root/'extensions').write_text('basicConstraints=critical,CA:FALSE\nkeyUsage=critical,digitalSignature,keyEncipherment\nextendedKeyUsage=serverAuth\nsubjectKeyIdentifier=hash\nauthorityKeyIdentifier=keyid:always,issuer\nsubjectAltName=DNS:localhost,DNS:host.docker.internal,IP:127.0.0.1\n')
        openssl('x509', '-req', '-in', str(root/'tls.csr'), '-CA', str(root/'ca.crt'), '-CAkey', str(root/'ca.key'), '-CAcreateserial', '-out', str(root/'tls.crt'), '-days', '1', '-extfile', str(root/'extensions'))
        token = secrets.token_urlsafe(48)
        (root/'token').write_text(token); (root/'sa').write_text('synthetic-service-identity')
        dedicated_token = secrets.token_urlsafe(48)
        (root/'dedicated').write_text(dedicated_token)
        (root/'producer').write_text('synthetic-producer')
        for f in root.iterdir(): f.chmod(0o600)
        adapter = http.server.ThreadingHTTPServer(('127.0.0.1', 0), Adapter)
        server_tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER); server_tls.minimum_version = ssl.TLSVersion.TLSv1_3
        server_tls.load_cert_chain(root/'tls.crt', root/'tls.key'); adapter.socket = server_tls.wrap_socket(adapter.socket, server_side=True)
        thread = threading.Thread(target=adapter.serve_forever, daemon=True); thread.start()
        client_tls = ssl.create_default_context(cafile=str(root/'ca.crt')); client_tls.minimum_version = ssl.TLSVersion.TLSv1_3
        try:
            for readonly, dedicated in [(True, False), (False, False), (True, True), (False, True)]:
                port = free_port(); mount = '/fixture' if a.docker_image else str(root)
                kube_host = 'host.docker.internal' if a.docker_image else '127.0.0.1'
                env = dict(os.environ, PRODUCT_KUBE_URL=f'https://{kube_host}:{adapter.server_port}',
                    PRODUCT_KUBE_CA_FILE=mount+'/ca.crt', PRODUCT_SA_TOKEN_FILE=mount+'/sa', PRODUCT_API_TOKEN_FILE=mount+'/token',
                    PRODUCT_TLS_CERT_FILE=mount+'/tls.crt', PRODUCT_TLS_KEY_FILE=mount+'/tls.key', PRODUCT_INSTANCE='advanced-fabric',
                    PRODUCT_NAMESPACE='legacy-fabric', PRODUCT_OBSERVATION_SERVICE='existing-observation', PRODUCT_READ_ONLY=str(readonly).lower(),
                    PRODUCT_LISTEN='0.0.0.0:17881' if a.docker_image else f'127.0.0.1:{port}')
                if dedicated:
                    env['PRODUCT_HOTCHECK_BINDING'] = json.dumps(binding)
                    del env['PRODUCT_API_TOKEN_FILE']
                    env['PRODUCT_HOTCHECK_TOKEN_FILE'] = mount+'/dedicated'
                    env['PRODUCT_NAMESPACE'] = meta['namespace']
                command = [str(Path(a.binary).resolve())]
                if a.docker_image:
                    container_name = 'fabric-readonly-qa-' + secrets.token_hex(6)
                    command = ['docker', 'run', '--name', container_name, '--rm', '--pull=never', '-p', f'127.0.0.1:{port}:17881', '-v', f'{root}:/fixture:ro', '-v', f'{Path(a.binary).resolve()}:/fabric-api:ro']
                    for key in env:
                        if key.startswith('PRODUCT_'): command += ['-e', key]
                    command += [a.docker_image, '/fabric-api']
                def ingest(event, writer_uid='test-store'):
                    writer = dict(env, PRODUCT_SA_TOKEN_FILE=mount+'/producer', PRODUCT_HOTCHECK_RECEIPT_UID=writer_uid)
                    for key in ['PRODUCT_HOTCHECK_TOKEN_FILE','PRODUCT_TLS_CERT_FILE','PRODUCT_TLS_KEY_FILE']:
                        writer.pop(key, None)
                    cmd = [str(Path(a.binary).resolve())]
                    if a.docker_image:
                        cmd = ['docker','run','-i','--rm','--pull=never','-v',f'{root}:/fixture:ro',
                               '-v',f'{Path(a.binary).resolve()}:/fabric-api:ro']
                        for key in writer:
                            if key.startswith('PRODUCT_'): cmd += ['-e',key]
                        cmd += [a.docker_image,'/fabric-api']
                    return subprocess.run(cmd+['ingest-hotcheck-receipt'], env=writer, input=json.dumps(event),
                                          capture_output=True, text=True, timeout=15)

                with (root/'process.log').open('wb') as log:
                    proc = subprocess.Popen(command, env=env, stdout=log, stderr=log)
                    revision = None
                    def request(path, body=None, auth=True, match=None):
                        nonlocal revision
                        identity = dedicated_token if dedicated else token
                        if auth == 'other':
                            identity = token if dedicated else dedicated_token
                        headers = {'Authorization':'Bearer '+identity} if auth else {}
                        if match: headers['If-Match'] = match
                        if body is not None: headers['Content-Type']='application/json'
                        req = urllib.request.Request(f'https://localhost:{port}'+path, headers=headers, data=None if body is None else json.dumps(body).encode())
                        try:
                            with urllib.request.urlopen(req, context=client_tls, timeout=2) as response:
                                revision = response.headers.get('ETag')
                                return response.status, json.load(response)
                        except urllib.error.HTTPError as response:
                            return response.code, json.loads(response.read() or b'{}')
                    try:
                        last_start_error = None
                        for _ in range(60):
                            try: request('/openapi.json', auth=False); break
                            except (OSError, urllib.error.URLError) as error:
                                if isinstance(getattr(error, "reason", None), ssl.SSLCertVerificationError): raise
                                last_start_error = str(error)
                                time.sleep(.2)
                        else:
                            log.flush()
                            raise AssertionError('native API did not start: '+str(last_start_error)+'; '+(root/'process.log').read_text()[-2000:])
                        if dedicated:
                            endpoint = '/v1/hotcheck/policy'
                            assert request('/v1/status')[0] == 404
                            assert request(endpoint, auth=False)[0] == 401
                            assert request(endpoint, auth='other')[0] == 401
                            for profile in ('fastest','balanced'):
                                assert request(endpoint)[0] == 200
                                match = revision
                                body = dict(profile=profile, dryRun=True)
                                code, preview = request(endpoint, body, match=match)
                                if readonly:
                                    assert code == 403 and not mutations
                                    break
                                assert code == 200 and policy['spec']['profile'] != profile
                                body.update(dryRun=False, approval=preview['approval'])
                                assert request(endpoint, body, match=match)[0] == 200
                                assert request(endpoint, body, match=match)[0] == 412
                                if profile == 'fastest':
                                    assert request('/v1/hotcheck/flows/'+flow_id)[0] == 404
                                    assert ingest(dict(flow,subject='other')).returncode != 0
                                    assert ingest(flow,'other').returncode != 0
                                    assert not receipts['data']
                                    for expected in ['recorded','unchanged']:
                                        result = ingest(flow)
                                        assert result.returncode == 0, result.stderr
                                        projected = json.loads(result.stdout)
                                        assert projected['result'] == expected
                                        assert projected['receipt']['enforcement'] == 'not_inferred'
                                    assert ingest(dict(flow,outcome='dropped')).returncode != 0
                                    assert receipts['metadata']['resourceVersion'] == '2'
                                receipt = request('/v1/hotcheck/flows/'+flow_id)
                                if profile == 'fastest':
                                    assert receipt[0] == 200 and receipt[1]['outcome'] == 'delivered'
                                else:
                                    assert receipt[0] == 409
                            continue
                        assert request('/v1/status', auth='other')[0] == 401
                        code, value = request('/v1/status')
                        if readonly:
                            assert code == 200 and value['mode']=='guarded-apply' and value['readOnly'] is True and value['freshnessSeconds']==300
                            assert request('/v1/subjects')[0] == 200
                            assert request('/v1/status', auth=False)[0] == 401
                            assert request('/v1/plans', {'action':'freshness.set','target':'advanced-fabric','parameters':{'seconds':301}})[0] == 403
                            assert request('/v1/operations', {'planID':'none','planDigest':'none'})[0] == 403
                        else: assert code == 409
                    finally:
                        proc.terminate()
                        try: proc.wait(timeout=10)
                        except subprocess.TimeoutExpired: proc.kill(); proc.wait()
                        if a.docker_image:
                            subprocess.run(['docker', 'rm', '-f', container_name], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            assert mutations == ['fastest','balanced'] and policy['spec']['profile']=='balanced'
            assert 'PATCH' not in calls and instance['spec']['mode']=='guarded-apply' and instance['spec']['applyEnabled'] is True
        finally:
            adapter.shutdown(); adapter.server_close(); thread.join(timeout=5)
    print(json.dumps({'fixture':'synthetic TLS adapter, not a cluster','activeRead':'passed','mutationRejected':'passed','defaultGuard':'passed','operatorPatchRequests':calls.count('PATCH'), 'dedicatedTransitions':mutations}))


if __name__ == '__main__': main()
