# SPDX-License-Identifier: MPL-2.0
"""Exercise the managed Direct renderer with loopback-only browser routing."""
import json
import os
from pathlib import Path
import re
import runpy
import ssl
import subprocess
import sys
from urllib.parse import urlsplit
import uuid


assert os.environ['ACHRIX_TEST_POSTGRES'] == os.environ['ACHRIX_TEST_THEMES'] == '1'
prefix = os.environ['FIXTURE_PREFIX']
assert re.fullmatch('achrixt_[0-9a-f]{12}', prefix)
root = Path(os.environ['FIXTURE_DIR'])
tls = root / 'https'
topology = tls / 'topology.json'
assert str(topology) == os.environ['ACHRIX_TOPOLOGY_FILE']
ingress = runpy.run_path('scripts/installer-ingress.py')
port = urlsplit(os.environ['CONTROL_URL']).port


def prepare(backend):
    config = json.loads(topology.read_text())
    certificates, sites = {}, []
    for name, folder in zip(('rah', 'orbit', 'folio'), ('kind-public', 'new-public', 'other-public'), strict=True):
        def address(prefix):
            host = f'{prefix}{name}.example.test'
            certificates[host] = tls / 'cert.pem', tls / 'key.pem'
            return f'https://{host}:{port}'

        claims = dict(public_url=address(''), management_url=address('admin-') + '/management',
                      preview_url=address('preview-'))
        sites.append((claims, root / folder))
    primary, publication = sites[0]
    rendered = ingress['render'](primary, backend, publication, Path('profiles/nginx').resolve(),
                                 certificates, ['127.0.0.1'], extra_sites=sites[1:])
    (tls / 'themes.conf').write_text(rendered)
    (tls / 'themes.json').write_text(json.dumps([claims for claims, _ in sites]))
    config['trusted_hosts'].extend(certificates)
    topology.write_text(json.dumps(config))

    # Initialize only the host-owned shared Media pool from the connections
    # fixture. The app enrolls its logical owner through the MCP workflow.
    pool = config['media_pools'][0]
    with (root / 'new-media' / '.achrix-media-pool').open('x') as marker:
        json.dump(dict(installation=config['installation_id'], pool=pool['id'], instance=str(uuid.uuid4()),
                       placement='shared', reuse_domain=None), marker)

    # Only the first, disposable site exists at bootstrap.
    subprocess.run(['psql', '-Xq', '-v', 'ON_ERROR_STOP=1', '-d', prefix + '_kind_control',
                    '-v', 'public=' + primary['public_url'], '-v', 'preview=' + primary['preview_url'],
                    '-v', 'admin=' + primary['management_url'].removesuffix('/management')],
                   input="""UPDATE sites SET public_origin=:'public', management_origin=:'admin',
                         management_base_path='/management', preview_origin=:'preview';""",
                   text=True, check=True)


if sys.argv[1] == 'prepare':
    prepare(int(sys.argv[2]))
else:
    assert sys.argv[1] == 'verify'
    params = dict(connect_address='127.0.0.1', context=ssl.create_default_context(cafile=tls / 'ca.pem'))
    for site in json.loads((tls / 'themes.json').read_text()):
        for channel, expected, status in [('public', 'public-route-observed', 200),
                                          ('preview', 'preview-route-observed', 410)]:
            result = ingress['probe_publication'](site[channel + '_url'], preview=channel == 'preview', **params)
            assert result['state'] == expected and result['http_status'] == status and result['tls_verified'], result
        result = ingress['probe_management'](site['management_url'], **params)
        assert result['state'] == 'guest-management-verified' and result['tls_verified'], result
    print('PASS: three isolated HTTPS profiles, managed Nginx routes, SNI, CA, guest logins and private preview probes')
