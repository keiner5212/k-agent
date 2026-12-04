import { describe, expect, it } from "vitest";

import { collectSessionChanges, toonFieldValue } from "./session-files";
import type { ChatMessage } from "@/types/chat";

describe("toonFieldValue", () => {
  it("extracts a quoted multi-line string with \\n escapes", () => {
    const source =
      'path: "smoke/note.txt"\nstartLine: 1\nendLine: 3\ncontent: "1: line A\\n2: line B\\n3: line C"';
    expect(toonFieldValue(source, "content")).toBe("1: line A\n2: line B\n3: line C");
  });

  it("extracts a quoted string with embedded double quotes", () => {
    const source = 'body: "say \\"hi\\" then leave"';
    expect(toonFieldValue(source, "body")).toBe('say "hi" then leave');
  });

  it("extracts an unquoted scalar", () => {
    expect(toonFieldValue("status: ok\npath: foo", "status")).toBe("ok");
  });

  it("returns empty string when the key is absent", () => {
    expect(toonFieldValue("status: ok", "missing")).toBe("");
  });

  it("keeps a file whose added and removed counts match", () => {
    const message: ChatMessage = {
      id: "m1",
      role: "assistant",
      content: "",
      toolRounds: [
        {
          reasoning: "",
          calls: [
            {
              id: "c1",
              name: "edit",
              output: "ok",
              display: { kind: "action", status: "ok", path: "src/a.ts", added: 2, removed: 2 },
            },
          ],
        },
      ],
    };
    expect(collectSessionChanges([message]).map((file) => file.path)).toEqual(["src/a.ts"]);
  });

  it("does not match a key that is a prefix of another key", () => {
    const source = "pathLong: a\npath: b";
    expect(toonFieldValue(source, "path")).toBe("b");
  });
});
