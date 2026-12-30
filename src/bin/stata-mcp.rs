fn main() -> Result<(), stata_bridge::execution::ExecutionError> {
    stata_bridge::mcp::run_stdio()
}
