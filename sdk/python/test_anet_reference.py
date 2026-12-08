"""Checks the Python reference against the test vector shared with the node
and the TypeScript SDK. Run: python3 -m unittest sdk/python/test_anet_reference.py"""

import pathlib
import re
import unittest
from datetime import datetime, timezone

from anet_reference import address_from_private_key, canonical_json, is_valid_address, recover_signer, sign_transfer

ROOT = pathlib.Path(__file__).resolve().parents[2]
KEY = re.search(r'const KEY = "([0-9a-f]{64})"', (ROOT / "sdk/typescript/test/sdk.test.ts").read_text()).group(1)
TO = "ANETFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF"
AT = datetime(2026, 11, 13, tzinfo=timezone.utc)


class ReferenceTest(unittest.TestCase):
    def vector(self):
        return sign_transfer(KEY, TO, 1000, 1, chain_id="anet-private-mainnet-1", memo="vector", at=AT)

    def test_matches_the_node_and_sdk_vector(self):
        self.assertEqual(address_from_private_key(KEY), "ANET7BD9723DB3CE4D6BFF7E02F4DEE5B0DCE36C")
        tx = self.vector()
        self.assertEqual(tx["tx_hash"], "6d67a01224553f1c57e4eb04ddafe4ec6537ef97d6b24ec5f48524772e485ebe")
        self.assertEqual(tx["signature"], "8b07e36c1a3311409bbef468e38e40f023cf1b984f45f6a7b7d1fe3435743d294847dd31c270d908a411cf30a05b3641c8a419d43f87aea494bf2d1c8f5fa77300")
        self.assertEqual(tx["timestamp"], "2026-11-13T00:00:00.000Z")

    def test_signer_recovers_and_tampering_is_detected(self):
        tx = self.vector()
        self.assertEqual(recover_signer(tx), tx["from"])
        with self.assertRaises(ValueError):
            recover_signer({**tx, "amount_ants": 1001})

    def test_canonical_json_and_addresses(self):
        self.assertEqual(canonical_json({"b": 1, "a": {"d": [True, None, "x"], "c": 18446744073709551615}}),
                         '{"a":{"c":18446744073709551615,"d":[true,null,"x"]},"b":1}')
        self.assertTrue(is_valid_address(TO))
        self.assertFalse(is_valid_address(TO.lower()))
        self.assertFalse(is_valid_address(TO[:-1]))
        with self.assertRaises(ValueError):
            sign_transfer(KEY, "ANETXYZ", 1, 1)


if __name__ == "__main__":
    unittest.main()
