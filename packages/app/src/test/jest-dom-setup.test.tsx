import { afterEach, describe, expect, it } from "vitest";
import { cleanup, render, screen } from "@testing-library/react";

// src/test/setup.ts registers @testing-library/jest-dom on vitest's `expect`.
// That registration silently depends on jest-dom and the test runner resolving
// the same `vitest` package, and on jest-dom's type augmentation matching
// vitest's `Assertion` signature. Nothing else in the suite uses the matchers,
// so exercise them here (runtime via `vitest run`, types via `tsc -b`).
describe("jest-dom setup", () => {
  afterEach(() => {
    cleanup();
  });

  it("registers the DOM matchers on expect", () => {
    render(<button disabled>ok</button>);
    const button = screen.getByText("ok");

    expect(button).toBeInTheDocument();
    expect(button).toBeDisabled();
    expect(button).not.toHaveTextContent("cancel");
    expect({ button }).toEqual({ button: expect.toBeInTheDocument() });
  });
});
