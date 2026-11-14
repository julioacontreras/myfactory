import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { createBrowserRouter, Navigate, RouterProvider } from "react-router";

import "@fontsource-variable/inter";
import "@fontsource-variable/outfit";
import "@fontsource-variable/jetbrains-mono";
import "./index.css";
import { Layout } from "./components/Layout";
import { Analyze } from "./pages/Analyze";
import { Code } from "./pages/Code";
import { ModulePage, PlanRedirect } from "./pages/ModulePlan";
import { Modules } from "./pages/Modules";
import { Projects } from "./pages/Projects";
import { Settings } from "./pages/Settings";
import { Ship } from "./pages/Ship";
import { Tracking } from "./pages/Tracking";

const router = createBrowserRouter([
  { path: "/", element: <Projects /> },
  {
    path: "/p/:projectId",
    element: <Layout />,
    children: [
      { index: true, element: <Navigate to="analyze" replace /> },
      { path: "analyze", element: <Analyze /> },
      { path: "modules", element: <Modules /> },
      { path: "modules/:moduleId", element: <ModulePage /> },
      // Ruta antigua: el plan ahora vive dentro de cada módulo.
      { path: "plan", element: <PlanRedirect /> },
      { path: "code", element: <Code /> },
      { path: "ship", element: <Ship /> },
      { path: "tracking", element: <Tracking /> },
      { path: "settings", element: <Settings /> },
    ],
  },
]);

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <RouterProvider router={router} />
  </StrictMode>,
);
