import logo from "../src-tauri/icons/icon.png";
import "./App.css";

export default function App() {
  return (
    <main className="flex min-h-screen flex-col items-center justify-center gap-4 bg-white text-zinc-900 dark:bg-zinc-950 dark:text-zinc-100">
      <img src={logo} alt="" className="size-20" />
      <h1 className="text-xl font-semibold">Stata Bridge Desktop</h1>
    </main>
  );
}
