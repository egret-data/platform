import { Route, Routes } from "react-router-dom";
import { NotFound } from "@/routes/NotFound";
import NewJobPage from "./NewJobPage";

/** Mounted at `/pipelines/:workspace/jobs/*`. The pages of one job and one change come with task 10b. */
export default function ScheduledJobRoutes() {
  return (
    <Routes>
      <Route path="new" element={<NewJobPage />} />
      <Route path="*" element={<NotFound />} />
    </Routes>
  );
}
