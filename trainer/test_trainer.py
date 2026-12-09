"""Pruebas del entrenador que no necesitan MLX: python3 -m unittest trainer/test_trainer.py"""

import json
import tempfile
import unittest
from pathlib import Path

import trainer


class TrainerTest(unittest.TestCase):
    def test_parses_last_losses(self):
        log = (
            "Iter 1: Val loss 2.100, Val took 1.0s\n"
            "Iter 10: Train loss 1.500, Learning Rate 1e-4\n"
            "Iter 20: Train loss 0.900, Learning Rate 1e-4\n"
            "Iter 20: Val loss 1.200, Val took 1.0s\n"
        )
        self.assertEqual(
            trainer.parse_losses(log), {"train_loss": 0.9, "iters": 20, "valid_loss": 1.2}
        )
        table = (
            "  iter   train_loss     tok/s     tokens\n"
            "     1    val 1.675    144.05s\n"
            "    10        1.234     350.1       2048\n"
            "    20        0.876     351.0       4096\n"
            "    20    val 1.100    10.00s\n"
        )
        self.assertEqual(
            trainer.parse_losses(table), {"train_loss": 0.876, "iters": 20, "valid_loss": 1.1}
        )

    def test_command_and_config(self):
        hp = dict(trainer.DEFAULTS)
        cmd = trainer.lora_command("base", Path("d"), Path("a"), hp, 7, Path("c.json"))
        self.assertIn("--train", cmd)
        self.assertIn("--grad-checkpoint", cmd)
        self.assertIn("--mask-prompt", cmd)
        self.assertEqual(cmd[cmd.index("--seed") + 1], "7")
        self.assertEqual(cmd[cmd.index("--adapter-path") + 1], "a")
        self.assertEqual(trainer.lora_config(hp)["lora_parameters"]["rank"], 8)

    def test_empty_valid_uses_last_train_line(self):
        with tempfile.TemporaryDirectory() as tmp:
            ds = Path(tmp) / "ds"
            ds.mkdir()
            (ds / "train.jsonl").write_text('{"a":1}\n{"a":2}\n')
            (ds / "valid.jsonl").write_text("")
            line = lambda n: json.dumps({"messages": [{"role": "user", "content": "x" * n}]})
            (ds / "train.jsonl").write_text(line(10) + "\n" + line(20) + "\n" + line(500) + "\n")
            out, dropped = trainer.training_data(ds, Path(tmp) / "data", max_chars=100)
            self.assertEqual(dropped, 1, "el demasiado largo se quita, no se corta")
            self.assertEqual((out / "valid.jsonl").read_text(), line(20) + "\n")
            self.assertEqual(len((out / "train.jsonl").read_text().splitlines()), 2)

    def test_active_link_and_env(self):
        with tempfile.TemporaryDirectory() as tmp:
            models = Path(tmp)
            (models / "adapters/m0002").mkdir(parents=True)
            trainer.point_active(
                models, {"version": "m0002", "base_model": "b", "adapter_path": "adapters/m0002"}
            )
            self.assertEqual(str((models / "active").readlink()), "adapters/m0002")
            self.assertIn("STUDENT_BASE_MODEL=b", (models / "active.env").read_text())
            cmd = trainer.Server(models, 8090).command()
            self.assertIn("--adapter-path", cmd)
            # Sin versión activa: ni enlace ni servidor.
            trainer.point_active(models, {"version": "", "base_model": "", "adapter_path": ""})
            self.assertFalse((models / "active").exists())
            self.assertIsNone(trainer.Server(models, 8090).command())

    def test_strips_fences(self):
        self.assertEqual(trainer.strip_fences("```rust\nfn a() {}\n```"), "fn a() {}\n")


if __name__ == "__main__":
    unittest.main()
