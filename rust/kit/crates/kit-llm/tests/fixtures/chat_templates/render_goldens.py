"""Reference renderer for kit-llm's chat-template goldens (Hugging Face transformers 4.57.3).

Usage (scratch venv): python -m venv v && v/bin/pip install transformers==4.57.3 jinja2
                      v/bin/python render_goldens.py
Renders every <model>/<case>.context.json with `render_jinja_template` (the engine behind
`tokenizer.apply_chat_template(messages, tools=…, tokenize=False)`) into <case>.golden.txt.
"""
import json
import pathlib

import transformers
from transformers.utils.chat_template_utils import render_jinja_template

root = pathlib.Path(__file__).parent
assert transformers.__version__ == "4.57.3", transformers.__version__
for model in sorted(p for p in root.iterdir() if p.is_dir()):
    template = (model / "chat_template.jinja").read_text()
    for ctx_file in sorted(model.glob("*.context.json")):
        ctx = json.loads(ctx_file.read_text())
        messages = ctx.pop("messages")
        tools = ctx.pop("tools", None)
        add_generation_prompt = ctx.pop("add_generation_prompt")
        rendered, _ = render_jinja_template(
            conversations=[messages],
            tools=tools,
            chat_template=template,
            add_generation_prompt=add_generation_prompt,
            **ctx,
        )
        out = model / ctx_file.name.replace(".context.json", ".golden.txt")
        out.write_text(rendered[0])
        print(out.relative_to(root), len(rendered[0]))
