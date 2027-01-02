import { render } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import dayjs from "dayjs";
import { SourceNote } from "../SourceNote";

const AS_OF = "2027-01-02T14:02:00";
const words = (state: string) => render(<SourceNote state={state as never} asOf={dayjs(AS_OF).toISOString()} />).container.textContent;

describe("SourceNote", () => {
  it("says what each source state means", () => {
    expect(words("current")).toBe("");
    expect(words("none")).toBe("");
    expect(words("late")).toBe("As of 14:02. Airflow does not answer.");
    expect(words("catching_up")).toBe("As of 14:02. Catching up.");
    expect(words("starting")).toBe("Airflow is starting.");
    expect(words("stopped")).toBe("Airflow is stopped. Schedules do not run. As of 14:02.");
    expect(words("blocked")).toBe("Airflow is blocked. Schedules do not run. As of 14:02.");
    expect(words("deleted")).toBe("This Airflow was deleted. Its history stays. As of 14:02.");
    expect(words("unmapped")).toBe("This environment no longer uses Airflow. Its history stays.");
    expect(words("something_new")).toBe("");
  });

  it("leaves the time out when nothing was ever read", () => {
    expect(render(<SourceNote state="stopped" asOf={null} />).container.textContent).toBe("Airflow is stopped. Schedules do not run.");
  });
});
